//! Port of caution/native: run an app in a native window, with the terminal in-process.

use crate::conn::{mem_pair, Conn};
use crate::node::Node;
use crate::session::Session;
use crate::types::Error;
use std::sync::Arc;

/// Whether the executable is inside a macOS `.app` bundle.
pub fn in_bundle() -> bool {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().contains(".app/Contents/MacOS/"))
        .unwrap_or(false)
}

/// Native window options (Go `native.Options` + `terminal.Options` screenshot/menu fields).
#[derive(Clone, Default)]
pub struct Options {
    pub title: String,
    pub w: i32,
    pub h: i32,
    pub serve: crate::Options,
    pub max_fps: i32,
    pub in_window_menu: bool,
    pub menu_auto_hide: bool,
    pub app_id: String,
    pub custom_titlebar: bool,
    pub titlebar_style: String,
    pub fullscreen: bool,
    pub hide_cursor: bool,
    pub exit_on_input: bool,
    pub maximized: bool,
    pub on_window: Option<Arc<dyn Fn(i32, i32, bool) + Send + Sync>>,
    pub shot: String,
    pub settle_ms: f64,
    pub clicks: String,
    pub frames: usize,
    pub frame_ms: f64,
}

/// Runs `mount` in a native window (or headless 2× screenshot mode when `o.shot` is non-empty).
/// Call on the main thread in window mode; blocks until the window closes (or shot completes).
/// The session runs on a background thread over an in-memory connection and is joined before returning.
pub fn run(mount: impl Fn(&Session) -> Node + Send + Sync + 'static, o: Options) -> Result<(), Error> {
    let (server, client) = mem_pair();
    let client = Arc::new(client);
    let vw = if o.w > 0 { o.w } else { 1180 };
    let vh = if o.h > 0 { o.h } else { 780 };
    let query = if !o.shot.is_empty() {
        format!("vw={vw}&vh={vh}&dpr=2")
    } else {
        format!("vw={vw}&vh={vh}")
    };
    let (handle, join) = crate::server::serve_conn_joined(Box::new(server), mount, &o.serve, &query);
    let res = bridge::run_terminal(Arc::clone(&client), &o);
    client.close();
    handle.close();
    let _ = join.join();
    res
}

/// In-process asset fetcher for native mode (matches Go `native.Run`'s in-process HTTP server):
/// serves `/fonts/<sha256>` from the font store and falls back to `http::serve_default` so
/// `serve_assets` and custom `http::handle*` routes work identically in native mode.
pub(crate) fn local_fetch(src: &str) -> Result<Vec<u8>, String> {
    let target = if let Some(rest) = src.strip_prefix("http://").or_else(|| src.strip_prefix("https://")) {
        match rest.find('/') {
            Some(i) => &rest[i..],
            None => "/",
        }
    } else {
        src
    };
    let target = target.split('#').next().unwrap_or(target);
    let (raw_path, raw_query) = match target.split_once('?') {
        Some((p, q)) => (p, q.to_string()),
        None => (target, String::new()),
    };
    let mut path = crate::http::unescape_path(raw_path);
    if !path.starts_with('/') {
        path.insert(0, '/');
    }
    let req = crate::http::Request {
        method: "GET".into(),
        path,
        raw_query,
        ..Default::default()
    };
    let mut w = crate::http::Response::new();
    if crate::assets::font_served(&req.path) {
        crate::assets::font_handler(&req, &mut w);
    } else {
        crate::http::serve_default(&req, &mut w);
    }
    if (200..300).contains(&w.status()) {
        Ok(w.body().to_vec())
    } else {
        Err(format!("caution native fetch {src}: HTTP {}", w.status()))
    }
}

/// Integration point with `caution-client`.
mod bridge {
    use super::*;

    #[cfg(not(feature = "client"))]
    pub(super) fn run_terminal(conn: Arc<crate::conn::MemConn>, _o: &Options) -> Result<(), Error> {
        conn.close();
        Err(Error::Other(
            "caution: native::run requires the \"client\" feature (enabled by default)".into(),
        ))
    }

    #[cfg(feature = "client")]
    pub(super) fn run_terminal(conn: Arc<crate::conn::MemConn>, o: &Options) -> Result<(), Error> {
        let client_opts = caution_client::Options {
            title: o.title.clone(),
            w: o.w.max(0) as u32,
            h: o.h.max(0) as u32,
            max_fps: o.max_fps.max(0) as u32,
            maximized: o.maximized,
            fullscreen: o.fullscreen,
            hide_cursor: o.hide_cursor,
            exit_on_input: o.exit_on_input,
            custom_titlebar: o.custom_titlebar,
            titlebar_style: o.titlebar_style.clone(),
            app_id: o.app_id.clone(),
            in_window_menu: o.in_window_menu,
            menu_auto_hide: o.menu_auto_hide,
            on_window: o.on_window.clone(),
            shot: o.shot.clone(),
            settle_ms: o.settle_ms,
            clicks: o.clicks.clone(),
            frames: o.frames.max(1),
            frame_ms: o.frame_ms,
            fetch: Some(Arc::new(local_fetch)),
            ..Default::default()
        };
        let c_read = Arc::clone(&conn);
        let c_write = Arc::clone(&conn);
        let c_close = Arc::clone(&conn);
        caution_client::run_conn(
            move || c_read.read_message(),
            move |b| c_write.write_message(b),
            move || c_close.close(),
            client_opts,
        )
        .map_err(|e| Error::Other(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_default_fields() {
        let o = Options {
            title: "demo".into(),
            w: 1000,
            h: 700,
            in_window_menu: true,
            menu_auto_hide: true,
            titlebar_style: "unified".into(),
            exit_on_input: true,
            on_window: Some(Arc::new(|_w, _h, _max| {})),
            shot: "out.png".into(),
            settle_ms: 1200.0,
            clicks: "10,20@100".into(),
            frames: 2,
            frame_ms: 16.0,
            ..Default::default()
        };
        assert!(o.in_window_menu);
        assert!(o.menu_auto_hide);
        assert_eq!(o.titlebar_style, "unified");
        assert!(o.exit_on_input);
        assert!(o.on_window.is_some());
        assert_eq!(o.shot, "out.png");
        assert_eq!(o.settle_ms, 1200.0);
        assert_eq!(o.clicks, "10,20@100");
        assert_eq!(o.frames, 2);
        assert_eq!(o.frame_ms, 16.0);
        assert!(!in_bundle());
    }

    #[test]
    fn local_fetch_serves_fonts_and_default_mux() {
        let font = b"wOF2 native local_fetch test".to_vec();
        let key = crate::assets::font_key(font.clone());
        assert_eq!(local_fetch(&format!("/fonts/{key}")).unwrap(), font);
        assert_eq!(local_fetch(&format!("http://in-process/fonts/{key}?v=1")).unwrap(), font);

        crate::http::handle_func("/native-fetch-custom", |r, w| {
            let v = r.query("q").unwrap_or_default();
            w.write(format!("custom:{v}").as_bytes());
        });
        assert_eq!(local_fetch("/native-fetch-custom?q=ok").unwrap(), b"custom:ok");
        assert!(local_fetch("/native-fetch-missing-404").is_err());
    }
}
