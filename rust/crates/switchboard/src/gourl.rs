//! The parts of Go's net/url that link and file detection rely on: url.Parse's leniency and
//! errors, and URL.String() path escaping. The `url` crate parses differently (it normalises
//! and rejects other things), which would change which text becomes a link.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GoUrl {
    pub scheme: String,
    pub opaque: String,
    pub user: bool,
    pub host: String,
    pub path: String,
    pub raw_query: String,
    pub fragment: String,
}

fn ishex(c: u8) -> bool {
    c.is_ascii_hexdigit()
}

fn unhex(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => c - b'A' + 10,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Path,
    Host,
    Fragment,
    UserPassword,
    QueryComponent,
}

/// Go's shouldEscape.
fn should_escape(c: u8, mode: Mode) -> bool {
    if c.is_ascii_alphanumeric() {
        return false;
    }
    if mode == Mode::Host {
        return !matches!(
            c,
            b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'=' | b':' | b'[' | b']' | b'<' | b'>' | b'"'
                | b'-' | b'_' | b'.' | b'~'
        );
    }
    match c {
        b'-' | b'_' | b'.' | b'~' => return false,
        b'$' | b'&' | b'+' | b',' | b'/' | b':' | b';' | b'=' | b'?' | b'@' => {
            return match mode {
                Mode::Path => c == b'?',
                Mode::UserPassword => c == b'@' || c == b'/' || c == b'?' || c == b':',
                Mode::QueryComponent => true,
                Mode::Fragment => false,
                Mode::Host => unreachable!(),
            }
        }
        _ => {}
    }
    if mode == Mode::Fragment && matches!(c, b'!' | b'(' | b')' | b'*') {
        return false;
    }
    true
}

fn unescape(s: &str, mode: Mode) -> Result<String, String> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                if i + 2 >= b.len() || !ishex(b[i + 1]) || !ishex(b[i + 2]) {
                    let end = (i + 3).min(b.len());
                    return Err(format!("invalid URL escape {:?}", &s[i..end]));
                }
                i += 3;
            }
            c => {
                if mode == Mode::Host && c < 0x80 && should_escape(c, mode) {
                    return Err(format!("invalid character {:?} in host name", c as char));
                }
                i += 1;
            }
        }
    }
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(unhex(b[i + 1]) << 4 | unhex(b[i + 2]));
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn get_scheme(raw: &str) -> Result<(String, &str), String> {
    for (i, c) in raw.bytes().enumerate() {
        if c.is_ascii_alphabetic() {
            continue;
        }
        if c.is_ascii_digit() || c == b'+' || c == b'-' || c == b'.' {
            if i == 0 {
                return Ok((String::new(), raw));
            }
            continue;
        }
        if c == b':' {
            if i == 0 {
                return Err("missing protocol scheme".into());
            }
            return Ok((raw[..i].to_string(), &raw[i + 1..]));
        }
        return Ok((String::new(), raw));
    }
    Ok((String::new(), raw))
}

fn valid_optional_port(port: &str) -> bool {
    if port.is_empty() {
        return true;
    }
    match port.strip_prefix(':') {
        Some(d) => d.bytes().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

fn parse_host(host: &str) -> Result<String, String> {
    if let Some(rest) = host.strip_prefix('[') {
        let Some(i) = rest.rfind(']') else { return Err("missing ']' in host".into()) };
        let port = &rest[i + 1..];
        if !valid_optional_port(port) {
            return Err(format!("invalid port {port:?} after host"));
        }
        return unescape(host, Mode::Host);
    }
    if let Some(i) = host.rfind(':') {
        if !valid_optional_port(&host[i..]) {
            return Err(format!("invalid port {:?} after host", &host[i..]));
        }
    }
    unescape(host, Mode::Host)
}

/// Go's url.Parse.
pub fn parse(raw: &str) -> Result<GoUrl, String> {
    let (u, frag) = match raw.split_once('#') {
        Some((u, f)) => (u, Some(f)),
        None => (raw, None),
    };
    let mut url = parse_no_frag(u)?;
    if let Some(f) = frag {
        url.fragment = unescape(f, Mode::Fragment)?;
    }
    Ok(url)
}

fn parse_no_frag(raw: &str) -> Result<GoUrl, String> {
    if raw.bytes().any(|c| c < 0x20 || c == 0x7f) {
        return Err("net/url: invalid control character in URL".into());
    }
    let mut url = GoUrl::default();
    if raw == "*" {
        url.path = "*".into();
        return Ok(url);
    }
    let (scheme, mut rest) = get_scheme(raw)?;
    url.scheme = scheme.to_ascii_lowercase();
    if rest.ends_with('?') && rest.matches('?').count() == 1 {
        rest = &rest[..rest.len() - 1];
    } else if let Some((r, q)) = rest.split_once('?') {
        url.raw_query = q.to_string();
        rest = r;
    }
    if !rest.starts_with('/') {
        if !url.scheme.is_empty() {
            url.opaque = rest.to_string();
            return Ok(url);
        }
        let seg = rest.split('/').next().unwrap_or("");
        if seg.contains(':') {
            return Err("first path segment in URL cannot contain colon".into());
        }
    }
    if (!url.scheme.is_empty() || !rest.starts_with("///")) && rest.starts_with("//") {
        let after = &rest[2..];
        let (authority, r) = match after.find('/') {
            Some(i) => (&after[..i], &after[i..]),
            None => (after, ""),
        };
        let host_part = match authority.rfind('@') {
            Some(i) => {
                url.user = true;
                unescape(&authority[..i], Mode::UserPassword)?;
                &authority[i + 1..]
            }
            None => authority,
        };
        url.host = parse_host(host_part)?;
        rest = r;
    }
    url.path = unescape(rest, Mode::Path)?;
    Ok(url)
}

/// The path as URL.String() writes it (Go's EscapedPath with the default encoding).
pub fn escape_path(p: &str) -> String {
    let mut out = String::with_capacity(p.len());
    for &c in p.as_bytes() {
        if should_escape(c, Mode::Path) {
            out.push_str(&format!("%{c:02X}"));
        } else {
            out.push(c as char);
        }
    }
    out
}

/// (&url.URL{Scheme: "file", Path: p}).String()
pub fn file_url(p: &str) -> String {
    let path = escape_path(p);
    if p.starts_with('/') {
        format!("file://{path}")
    } else if p.is_empty() {
        "file:".into()
    } else {
        format!("file:{path}")
    }
}

/// url.QueryEscape
pub fn query_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &c in s.as_bytes() {
        if c == b' ' {
            out.push('+');
        } else if should_escape(c, Mode::QueryComponent) {
            out.push_str(&format!("%{c:02X}"));
        } else {
            out.push(c as char);
        }
    }
    out
}

/// url.Values{...}.Encode(): keys sorted.
pub fn encode_values(pairs: &[(&str, &str)]) -> String {
    let mut v: Vec<_> = pairs.to_vec();
    v.sort_by(|a, b| a.0.cmp(b.0));
    v.iter().map(|(k, val)| format!("{}={}", query_escape(k), query_escape(val))).collect::<Vec<_>>().join("&")
}

/// url.ParseQuery(...).Get-style lookup of all values of a key.
pub fn query_values(raw_query: &str, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw_query.split('&') {
        if part.is_empty() || part.contains(';') {
            continue;
        }
        let (k, v) = part.split_once('=').unwrap_or((part, ""));
        let (Ok(k), Ok(v)) = (query_unescape(k), query_unescape(v)) else { continue };
        if k == key {
            out.push(v);
        }
    }
    out
}

pub fn query_unescape(s: &str) -> Result<String, String> {
    unescape(&s.replace('+', " "), Mode::QueryComponent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_like_go() {
        let u = parse("https://h2g2.example/wiki/Zaphod_(president)").unwrap();
        assert_eq!((u.scheme.as_str(), u.host.as_str(), u.path.as_str()), ("https", "h2g2.example", "/wiki/Zaphod_(president)"));
        let u = parse("mailto:slarti@h2g2.example").unwrap();
        assert_eq!(u.opaque, "slarti@h2g2.example");
        let u = parse("file:///w/My%20File.txt").unwrap();
        assert_eq!((u.host.as_str(), u.path.as_str()), ("", "/w/My File.txt"));
        assert!(parse("http://a:b/").is_err());
        assert!(parse("http://a%zz/").is_err());
        assert!(parse("http://a{b}/").is_err());
        assert_eq!(parse("http:///x").unwrap().path, "/x");
        assert_eq!(parse("file://localhost/etc/hosts").unwrap().host, "localhost");
        let u = parse("Switchboard://install/?theme=a.b").unwrap();
        assert_eq!((u.scheme.as_str(), u.host.as_str(), u.path.as_str(), u.raw_query.as_str()), ("switchboard", "install", "/", "theme=a.b"));
    }

    #[test]
    fn file_urls() {
        assert_eq!(file_url("/w/My File.txt"), "file:///w/My%20File.txt");
        assert_eq!(file_url("/w/a+b@c.go"), "file:///w/a+b@c.go");
    }
}
