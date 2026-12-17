//! Framework-neutral assets for the caution browser terminal.
use std::{borrow::Cow, io::Read, sync::OnceLock};

pub const APP_JS: &[u8] = include_bytes!("../embedded/app.js");
pub const TERM_WASM_GZIP: &[u8] = include_bytes!("../embedded/term.wasm.gz");
static RAW_WASM: OnceLock<Result<Vec<u8>, std::io::Error>> = OnceLock::new();

/// Source fingerprint shared with the Go terminal's bundle notification.
pub fn bundle_hash() -> &'static str {
    include_str!("../embedded/bundle.hash")
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.get(..16))
        .unwrap_or("")
}

#[derive(Debug, Clone)]
pub struct HostPageOptions<'a> {
    pub title: &'a str,
}
impl Default for HostPageOptions<'_> {
    fn default() -> Self {
        Self { title: "caution" }
    }
}

/// HTML for `/`. Assets and the WebSocket remain at absolute root paths, as in Go.
pub fn host_page(opts: HostPageOptions<'_>) -> String {
    let title = opts
        .title
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;");
    format!(
        r#"<!doctype html>
<html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title><style>html,body{{margin:0;height:100%;overflow:hidden;background:#16181d}}canvas{{display:block;width:100vw;height:100vh}}</style></head>
<body><canvas id="root"></canvas><script type="module" src="/app.js?v={}"></script></body></html>
"#,
        bundle_hash()
    )
}

/// Request metadata; pass the URL path and query separately (without `?`).
#[derive(Debug, Default)]
pub struct AssetRequest<'a> {
    pub path: &'a str,
    pub query: &'a str,
    pub accept_encoding: &'a str,
    pub if_none_match: &'a str,
}

/// Copy status, headers and body into the SDK's HTTP implementation.
#[derive(Debug)]
pub struct AssetResponse {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Cow<'static, [u8]>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Assets;
pub fn assets() -> Assets {
    Assets
}

impl Assets {
    /// Returns `None` for unknown paths; `/ws` and `/fonts/*` belong to the SDK.
    /// The caller handles HEAD by sending headers without the body.
    pub fn serve(&self, request: AssetRequest<'_>) -> Option<AssetResponse> {
        let content_type = match request.path {
            "/" => "text/html; charset=utf-8",
            "/app.js" => "text/javascript; charset=utf-8",
            "/term.wasm" => "application/wasm",
            _ => return None,
        };
        let mut r = AssetResponse {
            status: 200,
            headers: vec![("Content-Type", content_type.into())],
            body: Cow::Borrowed(&[]),
        };
        if request.path == "/" {
            r.headers.push(("Cache-Control", "no-cache".into()));
            r.body = Cow::Owned(host_page(HostPageOptions::default()).into_bytes());
            return Some(r);
        }
        if request.path == "/term.wasm" {
            r.headers.push(("Vary", "Accept-Encoding".into()));
        }
        let hash = bundle_hash();
        let versioned = !hash.is_empty()
            && request
                .query
                .split('&')
                .any(|p| p.strip_prefix("v=") == Some(hash));
        if versioned {
            r.headers.push((
                "Cache-Control",
                "public, max-age=31536000, immutable".into(),
            ));
        } else {
            let etag = format!("W/\"{hash}\"");
            r.headers.push(("Cache-Control", "no-cache".into()));
            r.headers.push(("ETag", etag.clone()));
            if !hash.is_empty()
                && request.if_none_match.split(',').any(|v| {
                    let v = v.trim();
                    v == "*" || v.trim_start_matches("W/") == etag.trim_start_matches("W/")
                })
            {
                r.status = 304;
                return Some(r);
            }
        }
        r.body = if request.path == "/app.js" {
            Cow::Borrowed(APP_JS)
        } else if accepts_gzip(request.accept_encoding) {
            r.headers.push(("Content-Encoding", "gzip".into()));
            Cow::Borrowed(TERM_WASM_GZIP)
        } else {
            match RAW_WASM.get_or_init(|| {
                let mut out = Vec::new();
                flate2::read::GzDecoder::new(TERM_WASM_GZIP).read_to_end(&mut out)?;
                Ok(out)
            }) {
                Ok(raw) => Cow::Borrowed(raw),
                Err(_) => {
                    r.status = 500;
                    r.headers
                        .retain(|(k, _)| *k != "Cache-Control" && *k != "Content-Type");
                    r.headers.push(("Cache-Control", "no-store".into()));
                    r.headers
                        .push(("Content-Type", "text/plain; charset=utf-8".into()));
                    Cow::Borrowed(b"caution: embedded term.wasm.gz is corrupt")
                }
            }
        };
        Some(r)
    }
}

fn accepts_gzip(header: &str) -> bool {
    let mut wildcard = false;
    for part in header.split(',') {
        let mut parts = part.trim().split(';');
        let coding = parts.next().unwrap_or("").trim();
        let quality = parts
            .filter_map(|p| p.trim().strip_prefix("q="))
            .next()
            .map_or(1.0, |s| s.parse::<f32>().unwrap_or(0.0));
        if coding.eq_ignore_ascii_case("gzip") {
            return quality > 0.0;
        }
        if coding == "*" {
            wildcard = quality > 0.0;
        }
    }
    wildcard
}

#[cfg(test)]
mod tests {
    use super::*;
    fn get(path: &str) -> AssetResponse {
        assets()
            .serve(AssetRequest {
                path,
                ..Default::default()
            })
            .unwrap()
    }
    #[test]
    fn artifacts_and_routes() {
        assert_eq!(&get("/term.wasm").body[..8], b"\0asm\x01\0\0\0");
        assert_eq!(get("/app.js").body.as_ref(), APP_JS);
        assert!(assets()
            .serve(AssetRequest {
                path: "/ws",
                ..Default::default()
            })
            .is_none());
        assert!(host_page(HostPageOptions { title: "</title>&" }).contains("&lt;/title&gt;&amp;"));
        assert_eq!(bundle_hash().len(), 16);
    }
    #[test]
    fn negotiation_and_cache() {
        for (encoding, gzip) in [
            ("gzip", true),
            ("br, gzip;q=0.5", true),
            ("gzip;q=0, *;q=1", false),
            ("xgzip", false),
            ("", false),
        ] {
            let r = assets()
                .serve(AssetRequest {
                    path: "/term.wasm",
                    accept_encoding: encoding,
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(
                r.headers.iter().any(|(k, _)| *k == "Content-Encoding"),
                gzip
            );
            assert!(r
                .headers
                .iter()
                .any(|(k, v)| *k == "Vary" && v == "Accept-Encoding"));
        }
        let tag = format!("W/\"{}\"", bundle_hash());
        let r = assets()
            .serve(AssetRequest {
                path: "/app.js",
                if_none_match: &tag,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(r.status, 304);
        assert!(r.body.is_empty());
        let query = format!("v={}", bundle_hash());
        let r = assets()
            .serve(AssetRequest {
                path: "/app.js",
                query: &query,
                if_none_match: &tag,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(r.status, 200);
        assert!(r
            .headers
            .iter()
            .any(|(k, v)| *k == "Cache-Control" && v.contains("immutable")));
    }
}
