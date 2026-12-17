//! sb-browser: port of browser.go and browser_outline.go.
//!
//! One headless Chrome per app, one isolated browser context (tab) per session. The host is
//! generic over the session key `K` so it does not depend on sb-core; the binary keys it by
//! agent and passes a change callback (Go's `Hub.browserChanged`).

pub mod cdp;
pub mod keys;
pub mod outline;

use std::collections::HashMap;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Value};

use cdp::{CdpError, Conn, Deadline};
pub use keys::{key_for, CdpKey, MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT};
pub use outline::{build_outline, clip_runes, contained_point, AxNode, Refs};

pub const BROWSER_W: u32 = 1280;
pub const BROWSER_H: u32 = 800;
pub const CONSOLE_KEEP: usize = 200;
pub const BROWSER_TIMEOUT: Duration = Duration::from_secs(30);
pub const SETTLE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error, Clone, PartialEq)]
pub enum BrowserError {
    #[error("no Google Chrome or Chromium was found on this machine; install Google Chrome to use the browser")]
    NoBrowser,
    #[error("start {bin}: {msg}")]
    Start { bin: String, msg: String },
    #[error("{0}")]
    Other(String),
}

/// Go's browserAllowed(m Meta): only local, non-cloud sessions get a browser.
pub fn browser_allowed(host: &str, cloud: bool) -> bool {
    host.is_empty() && !cloud
}

pub fn find_browser() -> String {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        for app in ["Google Chrome.app/Contents/MacOS/Google Chrome", "Chromium.app/Contents/MacOS/Chromium"] {
            for dir in [PathBuf::from("/Applications"), home.join("Applications")] {
                let p = dir.join(app);
                if is_executable(&p) {
                    return p.to_string_lossy().into_owned();
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        for name in ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser"] {
            if let Some(p) = look_path(name) {
                return p;
            }
        }
    }
    String::new()
}

#[cfg(target_os = "linux")]
fn look_path(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| is_executable(p)).map(|p| p.to_string_lossy().into_owned())
}

pub fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        matches!(std::fs::metadata(p), Ok(m) if !m.is_dir() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

/// Metadata of one screencast frame (page.ScreencastFrameMetadata).
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct FrameMeta {
    pub offset_top: f64,
    pub page_scale_factor: f64,
    pub device_width: f64,
    pub device_height: f64,
    pub scroll_offset_x: f64,
    pub scroll_offset_y: f64,
    pub timestamp: Option<f64>,
}

pub type FrameFn = Arc<dyn Fn(&[u8], &FrameMeta) + Send + Sync>;
pub type ChangeFn<K> = Arc<dyn Fn(&K) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseKind {
    Pressed,
    Released,
    Moved,
    Wheel,
}

impl MouseKind {
    pub fn as_cdp(self) -> &'static str {
        match self {
            MouseKind::Pressed => "mousePressed",
            MouseKind::Released => "mouseReleased",
            MouseKind::Moved => "mouseMoved",
            MouseKind::Wheel => "mouseWheel",
        }
    }
}

struct Running {
    conn: Arc<Conn>,
    child: Child,
}

struct HostInner<K> {
    started: bool,
    err: Option<BrowserError>,
    run: Option<Arc<Mutex<Running>>>,
    tabs: HashMap<K, Arc<SessionBrowser<K>>>,
}

/// Go's browserHost.
pub struct BrowserHost<K: Eq + Hash + Clone + Send + Sync + 'static> {
    data_dir: Option<PathBuf>,
    on_change: ChangeFn<K>,
    inner: Mutex<HostInner<K>>,
}

#[derive(Default)]
struct SbState {
    conn: Option<Arc<Conn>>,
    session: String,
    target: String,
    context: String,
    err: Option<String>,
    url: String,
    title: String,
    console: Vec<String>,
    refs: Option<Refs>,
    on_frame: Option<FrameFn>,
    casting: bool,
    caster: u64,
}

/// Go's sessionBrowser: one session's tab.
pub struct SessionBrowser<K> {
    key: K,
    on_change: ChangeFn<K>,
    st: Mutex<SbState>,
    navigate: Mutex<()>,
}

impl<K: Eq + Hash + Clone + Send + Sync + 'static> BrowserHost<K> {
    /// `data_dir` is platform.DataDir() (the profile goes in `<data_dir>/switchboard/browser`);
    /// `on_change` is called whenever a session's browser status or URL changes.
    pub fn new(data_dir: Option<PathBuf>, on_change: ChangeFn<K>) -> Self {
        BrowserHost {
            data_dir,
            on_change,
            inner: Mutex::new(HostInner { started: false, err: None, run: None, tabs: HashMap::new() }),
        }
    }

    fn start(&self) -> Result<Arc<Conn>, BrowserError> {
        let mut g = self.inner.lock();
        if g.started {
            return match (&g.run, &g.err) {
                (Some(r), _) => Ok(r.lock().conn.clone()),
                (None, Some(e)) => Err(e.clone()),
                (None, None) => Err(BrowserError::Other("the browser is not running".into())),
            };
        }
        g.started = true;
        let bin = find_browser();
        if bin.is_empty() {
            g.err = Some(BrowserError::NoBrowser);
            return Err(BrowserError::NoBrowser);
        }
        let base = self.data_dir.clone().unwrap_or_else(std::env::temp_dir);
        let profile = base.join("switchboard").join("browser");
        if let Err(e) = mkdir_private(&profile) {
            let e = BrowserError::Other(e.to_string());
            g.err = Some(e.clone());
            return Err(e);
        }
        let base_name = Path::new(&bin).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let started = cdp::launch(&bin, &cdp::chrome_args(&profile, BROWSER_W, BROWSER_H), Duration::from_secs(20))
            .and_then(|(mut child, ws)| match Conn::connect(&ws) {
                Ok(c) => Ok((child, c)),
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    Err(e)
                }
            });
        match started {
            Ok((child, conn)) => {
                g.run = Some(Arc::new(Mutex::new(Running { conn: conn.clone(), child })));
                Ok(conn)
            }
            Err(e) => {
                let e = BrowserError::Start { bin: base_name, msg: e.to_string() };
                g.err = Some(e.clone());
                Err(e)
            }
        }
    }

    pub fn shutdown(&self) {
        let run = {
            let mut g = self.inner.lock();
            g.started = false;
            g.err = None;
            g.tabs.clear();
            g.run.take()
        };
        if let Some(r) = run {
            let mut r = r.lock();
            let dl = Deadline::after(Duration::from_secs(2));
            let _ = r.conn.call("", "Browser.close", json!({}), dl);
            r.conn.close();
            std::thread::sleep(Duration::from_millis(50));
            let _ = r.child.kill();
            let _ = r.child.wait();
        }
    }

    pub fn existing(&self, key: &K) -> Option<Arc<SessionBrowser<K>>> {
        self.inner.lock().tabs.get(key).cloned()
    }

    /// Returns the session's tab, opening it (and the browser) if needed.
    pub fn session(&self, key: &K) -> (Arc<SessionBrowser<K>>, Result<(), BrowserError>) {
        let sb = {
            let mut g = self.inner.lock();
            g.tabs
                .entry(key.clone())
                .or_insert_with(|| {
                    Arc::new(SessionBrowser {
                        key: key.clone(),
                        on_change: self.on_change.clone(),
                        st: Mutex::new(SbState::default()),
                        navigate: Mutex::new(()),
                    })
                })
                .clone()
        };
        let mut st = sb.st.lock();
        if st.conn.is_some() {
            drop(st);
            return (sb, Ok(()));
        }
        let res = self.start().and_then(|conn| open_tab(&sb, &conn, &mut st).map(|_| ()));
        st.err = res.as_ref().err().map(|e| e.to_string());
        drop(st);
        (self.on_change)(key);
        (sb, res)
    }

    pub fn close(&self, key: &K) {
        let sb = self.inner.lock().tabs.remove(key);
        let Some(sb) = sb else { return };
        let mut st = sb.st.lock();
        let conn = st.conn.take();
        st.on_frame = None;
        let (session, target, context) = (std::mem::take(&mut st.session), std::mem::take(&mut st.target), std::mem::take(&mut st.context));
        drop(st);
        if let Some(conn) = conn {
            conn.listen(&session, None);
            std::thread::spawn(move || {
                let dl = Deadline::after(Duration::from_secs(5));
                let _ = conn.call("", "Target.closeTarget", json!({"targetId": target}), dl);
                let _ = conn.call("", "Target.disposeBrowserContext", json!({"browserContextId": context}), dl);
            });
        }
    }
}

fn mkdir_private(p: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(p)
}

fn cdp_err(e: CdpError) -> BrowserError {
    BrowserError::Other(e.to_string())
}

fn open_tab<K: Eq + Hash + Clone + Send + Sync + 'static>(
    sb: &Arc<SessionBrowser<K>>,
    conn: &Arc<Conn>,
    st: &mut SbState,
) -> Result<(), BrowserError> {
    let dl = Deadline::after(BROWSER_TIMEOUT);
    let ctx = conn.call("", "Target.createBrowserContext", json!({}), dl).map_err(cdp_err)?;
    let context = str_of(&ctx, "browserContextId");
    let t = conn
        .call("", "Target.createTarget", json!({"url": "about:blank", "browserContextId": context, "newWindow": true}), dl)
        .map_err(cdp_err)?;
    let target = str_of(&t, "targetId");
    let a = conn.call("", "Target.attachToTarget", json!({"targetId": target, "flatten": true}), dl).map_err(cdp_err)?;
    let session = str_of(&a, "sessionId");
    let weak = Arc::downgrade(sb);
    conn.listen(
        &session,
        Some(Arc::new(move |m: &str, p: &Value| {
            if let Some(sb) = weak.upgrade() {
                sb.event(m, p)
            }
        })),
    );
    let steps: [(&str, Value); 7] = [
        ("Runtime.enable", json!({})),
        ("Network.enable", json!({})),
        ("Page.enable", json!({})),
        ("DOM.enable", json!({})),
        ("Page.setLifecycleEventsEnabled", json!({"enabled": true})),
        (
            "Emulation.setDeviceMetricsOverride",
            json!({"width": BROWSER_W, "height": BROWSER_H, "deviceScaleFactor": 1.0, "mobile": false}),
        ),
        ("Emulation.setTouchEmulationEnabled", json!({"enabled": false})),
    ];
    let mut res = Ok(());
    for (m, p) in steps {
        if let Err(e) = conn.call(&session, m, p, dl) {
            res = Err(cdp_err(e));
            break;
        }
    }
    if let Err(e) = res {
        conn.listen(&session, None);
        let _ = conn.call("", "Target.closeTarget", json!({"targetId": target}), dl);
        let _ = conn.call("", "Target.disposeBrowserContext", json!({"browserContextId": context}), dl);
        return Err(e);
    }
    st.conn = Some(conn.clone());
    st.session = session;
    st.target = target;
    st.context = context;
    Ok(())
}

fn str_of(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

/// Go's remoteText(*runtime.RemoteObject).
pub fn remote_text(o: &Value) -> String {
    if o.is_null() {
        return String::new();
    }
    if let Some(v) = o.get("value") {
        if let Some(s) = v.as_str() {
            return s.to_string();
        }
        return v.to_string();
    }
    if let Some(u) = o.get("unserializableValue").and_then(Value::as_str) {
        if !u.is_empty() {
            return u.to_string();
        }
    }
    str_of(o, "description")
}

/// Go's clip(s, n) from view.go: collapse whitespace, cut to n runes with "…".
pub fn clip(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > n {
        let keep = n.saturating_sub(1).max(1);
        return s.chars().take(keep).collect::<String>() + "…";
    }
    s
}

/// Converts Accessibility.getFullAXTree nodes to outline nodes (Go's axNodes).
pub fn ax_nodes(nodes: &[Value]) -> Vec<AxNode> {
    fn val(v: Option<&Value>) -> String {
        match v.and_then(|v| v.get("value")) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(o) => o.to_string(),
        }
    }
    nodes
        .iter()
        .map(|n| {
            let mut x = AxNode {
                id: str_of(n, "nodeId"),
                parent: str_of(n, "parentId"),
                ignored: n.get("ignored").and_then(Value::as_bool).unwrap_or(false),
                role: val(n.get("role")),
                name: val(n.get("name")),
                value: val(n.get("value")),
                backend: n.get("backendDOMNodeId").and_then(Value::as_i64).unwrap_or(0),
                ..Default::default()
            };
            if let Some(c) = n.get("childIds").and_then(Value::as_array) {
                x.children = c.iter().filter_map(Value::as_str).map(str::to_string).collect();
            }
            for p in n.get("properties").and_then(Value::as_array).into_iter().flatten() {
                let name = p.get("name").and_then(Value::as_str).unwrap_or("");
                match name {
                    "level" => x.level = val(p.get("value")),
                    "checked" | "disabled" | "expanded" | "selected" => {
                        let v = val(p.get("value"));
                        if !v.is_empty() && v != "false" {
                            x.states.push(name.to_string());
                        }
                    }
                    _ => {}
                }
            }
            x
        })
        .collect()
}

pub const SELECT_ALL_JS: &str = r#"function() {
	this.focus();
	if (typeof this.select === "function") { this.select(); return; }
	const r = document.createRange();
	r.selectNodeContents(this);
	const s = window.getSelection();
	s.removeAllRanges();
	s.addRange(r);
}"#;

type Ctx = (Arc<Conn>, String, Deadline);

impl<K: Clone + Send + Sync + 'static> SessionBrowser<K> {
    pub fn session_key(&self) -> &K {
        &self.key
    }

    // runs on the I/O thread, can't send commands that wait from here
    fn event(self: &Arc<Self>, method: &str, p: &Value) {
        match method {
            "Page.frameNavigated" => {
                let f = &p["frame"];
                if f.is_object() && str_of(f, "parentId").is_empty() {
                    self.st.lock().url = str_of(f, "url") + &str_of(f, "urlFragment");
                    (self.on_change)(&self.key);
                }
            }
            "Page.navigatedWithinDocument" => {
                self.st.lock().url = str_of(p, "url");
                (self.on_change)(&self.key);
            }
            "Runtime.consoleAPICalled" => {
                let parts: Vec<String> = p["args"].as_array().into_iter().flatten().map(remote_text).collect();
                self.log(&str_of(p, "type"), &parts.join(" "));
            }
            "Runtime.exceptionThrown" => {
                let d = &p["exceptionDetails"];
                if d.is_object() {
                    let mut msg = str_of(d, "text");
                    let desc = str_of(&d["exception"], "description");
                    if !desc.is_empty() {
                        msg = desc;
                    }
                    self.log("exception", &msg);
                }
            }
            "Page.screencastFrame" => {
                let (f, conn, session) = {
                    let st = self.st.lock();
                    (st.on_frame.clone(), st.conn.clone(), st.session.clone())
                };
                if let Some(f) = f {
                    if let Ok(data) = base64::engine::general_purpose::STANDARD.decode(str_of(p, "data")) {
                        let meta: FrameMeta = serde_json::from_value(p["metadata"].clone()).unwrap_or_default();
                        f(&data, &meta);
                    }
                }
                if let Some(conn) = conn {
                    conn.send(&session, "Page.screencastFrameAck", json!({"sessionId": p["sessionId"]}));
                }
            }
            _ => {}
        }
    }

    fn log(&self, level: &str, msg: &str) {
        let mut st = self.st.lock();
        st.console.push(format!("{level}: {}", clip(msg, 2000)));
        let n = st.console.len();
        if n > CONSOLE_KEEP {
            st.console.drain(..n - CONSOLE_KEEP);
        }
    }

    /// The current URL and the error from opening the tab, if any.
    pub fn status(&self) -> (String, Option<String>) {
        let st = self.st.lock();
        (st.url.clone(), st.err.clone())
    }

    pub fn title(&self) -> String {
        self.st.lock().title.clone()
    }

    fn context(&self) -> anyhow::Result<Ctx> {
        let st = self.st.lock();
        match &st.conn {
            Some(c) if !c.is_closed() => Ok((c.clone(), st.session.clone(), Deadline::after(BROWSER_TIMEOUT))),
            _ => anyhow::bail!("the browser for this session is closed"),
        }
    }

    fn call(ctx: &Ctx, method: &str, params: Value) -> Result<Value, CdpError> {
        ctx.0.call(&ctx.1, method, params, ctx.2)
    }

    fn evaluate(ctx: &Ctx, expr: &str) -> anyhow::Result<Value> {
        let r = Self::call(
            ctx,
            "Runtime.evaluate",
            json!({"expression": expr, "returnByValue": true, "objectGroup": "console", "includeCommandLineAPI": true}),
        )?;
        if let Some(d) = r.get("exceptionDetails") {
            let desc = str_of(&d["exception"], "description");
            anyhow::bail!("encountered exception '{}'", if desc.is_empty() { str_of(d, "text") } else { desc });
        }
        Ok(r["result"].get("value").cloned().unwrap_or(Value::Null))
    }

    pub fn navigate(&self, url: &str) -> anyhow::Result<String> {
        let mut url = url.to_string();
        if !url.contains("://") && !url.starts_with("about:") && !url.starts_with("data:") {
            url = format!("https://{url}");
        }
        let ctx = self.context()?;
        let _nav = self.navigate.lock();
        navigate_and_wait(&ctx, &url)?;
        self.page_line(&ctx)
    }

    pub fn back(&self) -> anyhow::Result<String> {
        let ctx = self.context()?;
        let _nav = self.navigate.lock();
        history_step(&ctx, -1, SETTLE_TIMEOUT)?;
        self.page_line(&ctx)
    }

    fn page_line(&self, ctx: &Ctx) -> anyhow::Result<String> {
        let title = value_string(Self::evaluate(ctx, "document.title")?);
        let loc = value_string(Self::evaluate(ctx, "document.location.toString()")?);
        {
            let mut st = self.st.lock();
            st.title = title.clone();
            st.url = loc.clone();
        }
        Ok(format!("Title: {title}\nURL: {loc}"))
    }

    pub fn snapshot(&self) -> anyhow::Result<String> {
        let ctx = self.context()?;
        let head = self.page_line(&ctx)?;
        let tree = Self::call(&ctx, "Accessibility.getFullAXTree", json!({}))?;
        let nodes = ax_nodes(tree["nodes"].as_array().map(Vec::as_slice).unwrap_or(&[]));
        let (text, refs) = build_outline(&nodes);
        self.st.lock().refs = Some(refs);
        Ok(format!("{head}\n\n{text}"))
    }

    fn element(&self, r: &str) -> anyhow::Result<i64> {
        let st = self.st.lock();
        let Some(refs) = &st.refs else { anyhow::bail!("take a browser_snapshot first to get element refs") };
        match refs.get(r.trim()) {
            Some(id) => Ok(*id),
            None => anyhow::bail!(
                "no element {} in the last snapshot; take a new browser_snapshot",
                outline::go_quote(r)
            ),
        }
    }

    fn center(ctx: &Ctx, id: i64) -> anyhow::Result<(f64, f64)> {
        let _ = Self::call(ctx, "DOM.scrollIntoViewIfNeeded", json!({"backendNodeId": id}));
        let res = Self::call(ctx, "DOM.getContentQuads", json!({"backendNodeId": id}))?;
        for q in res["quads"].as_array().into_iter().flatten() {
            let q: Vec<f64> = q.as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
            if q.len() < 8 {
                continue;
            }
            return Ok(((q[0] + q[2] + q[4] + q[6]) / 4.0, (q[1] + q[3] + q[5] + q[7]) / 4.0));
        }
        anyhow::bail!("the element is not visible on the page")
    }

    pub fn click(&self, r: &str) -> anyhow::Result<String> {
        let id = self.element(r)?;
        let ctx = self.context()?;
        let (x, y) = Self::center(&ctx, id)?;
        mouse(&ctx, MouseKind::Moved, x, y, "none", 0)?;
        mouse(&ctx, MouseKind::Pressed, x, y, "left", 1)?;
        mouse(&ctx, MouseKind::Released, x, y, "left", 1)?;
        std::thread::sleep(Duration::from_millis(300));
        self.page_line(&ctx)
    }

    pub fn type_text(&self, r: &str, text: &str, submit: bool) -> anyhow::Result<String> {
        let id = self.element(r)?;
        let ctx = self.context()?;
        let obj = Self::call(&ctx, "DOM.resolveNode", json!({"backendNodeId": id}))?;
        let oid = str_of(&obj["object"], "objectId");
        if oid.is_empty() {
            anyhow::bail!("the element is gone; take a new browser_snapshot");
        }
        Self::call(&ctx, "Runtime.callFunctionOn", json!({"functionDeclaration": SELECT_ALL_JS, "objectId": oid}))?;
        if !text.is_empty() {
            Self::call(&ctx, "Input.insertText", json!({"text": text}))?;
        }
        if submit {
            send_key(&ctx, &keys::KEY_ENTER, 0)?;
            std::thread::sleep(Duration::from_millis(500));
        }
        self.page_line(&ctx)
    }

    /// PNG bytes of the visible page.
    pub fn screenshot(&self) -> anyhow::Result<Vec<u8>> {
        let ctx = self.context()?;
        let r = Self::call(&ctx, "Page.captureScreenshot", json!({"format": "png"}))?;
        Ok(base64::engine::general_purpose::STANDARD.decode(str_of(&r, "data"))?)
    }

    pub fn console(&self) -> String {
        let st = self.st.lock();
        if st.console.is_empty() {
            return "No console messages.".into();
        }
        let n = st.console.len();
        st.console[n.saturating_sub(50)..].join("\n")
    }

    /// Starts a screencast that calls `f` with each JPEG frame; returns the caster id for stop_cast.
    pub fn cast(&self, f: FrameFn) -> (u64, anyhow::Result<()>) {
        let (id, was) = {
            let mut st = self.st.lock();
            st.on_frame = Some(f);
            st.caster += 1;
            let was = st.casting;
            st.casting = true;
            (st.caster, was)
        };
        let ctx = match self.context() {
            Ok(c) => c,
            Err(e) => return (id, Err(e)),
        };
        if was {
            let _ = Self::call(&ctx, "Page.stopScreencast", json!({}));
        }
        let r = Self::call(
            &ctx,
            "Page.startScreencast",
            json!({"format": "jpeg", "quality": 75, "maxWidth": BROWSER_W * 2, "maxHeight": BROWSER_H * 2, "everyNthFrame": 1}),
        );
        (id, r.map(|_| ()).map_err(Into::into))
    }

    pub fn stop_cast(&self, id: u64) {
        let was = {
            let mut st = self.st.lock();
            if id != st.caster {
                return;
            }
            st.on_frame = None;
            std::mem::replace(&mut st.casting, false)
        };
        if !was {
            return;
        }
        if let Ok(ctx) = self.context() {
            let _ = Self::call(&ctx, "Page.stopScreencast", json!({}));
        }
    }

    pub fn mouse(&self, kind: MouseKind, x: f64, y: f64) {
        let Ok(ctx) = self.context() else { return };
        let clicks = if kind == MouseKind::Moved { 0 } else { 1 };
        let _ = mouse(&ctx, kind, x, y, "left", clicks);
    }

    pub fn wheel(&self, x: f64, y: f64, dx: f64, dy: f64) {
        let Ok(ctx) = self.context() else { return };
        let _ = Self::call(
            &ctx,
            "Input.dispatchMouseEvent",
            json!({"type": "mouseWheel", "x": x, "y": y, "button": "none", "buttons": 0, "clickCount": 0, "deltaX": dx, "deltaY": dy}),
        );
    }

    pub fn insert_text(&self, text: &str) {
        let Ok(ctx) = self.context() else { return };
        let _ = Self::call(&ctx, "Input.insertText", json!({"text": text}));
    }

    pub fn key(&self, name: &str, mods: i64) {
        let Some(k) = key_for(name) else { return };
        let Ok(ctx) = self.context() else { return };
        let _ = send_key(&ctx, &k, mods);
    }
}

fn value_string(v: Value) -> String {
    match v {
        Value::String(s) => s,
        Value::Null => String::new(),
        o => o.to_string(),
    }
}

// cdproto drops zero fields, and Chrome rejects mouse events without x/y and wheel events without both deltas
fn mouse(ctx: &Ctx, kind: MouseKind, x: f64, y: f64, button: &str, clicks: i64) -> anyhow::Result<()> {
    let buttons = if button == "left" && kind != MouseKind::Released { 1 } else { 0 };
    let mut p = json!({"type": kind.as_cdp(), "x": x, "y": y, "buttons": buttons, "clickCount": clicks});
    if !button.is_empty() {
        p["button"] = json!(button);
    }
    ctx.0.call(&ctx.1, "Input.dispatchMouseEvent", p, ctx.2)?;
    Ok(())
}

fn send_key(ctx: &Ctx, k: &CdpKey, mods: i64) -> anyhow::Result<()> {
    let mut text = k.text;
    if mods & (MOD_CTRL | MOD_ALT | MOD_META) != 0 {
        text = "";
    }
    let down = if text.is_empty() { "rawKeyDown" } else { "keyDown" };
    let mut p = json!({"type": down, "key": k.key, "code": k.code});
    let set_common = |p: &mut Value| {
        if k.vk != 0 {
            p["windowsVirtualKeyCode"] = json!(k.vk);
            p["nativeVirtualKeyCode"] = json!(k.vk);
        }
        if mods != 0 {
            p["modifiers"] = json!(mods);
        }
    };
    if !text.is_empty() {
        p["text"] = json!(text);
        p["unmodifiedText"] = json!(text);
    }
    set_common(&mut p);
    ctx.0.call(&ctx.1, "Input.dispatchKeyEvent", p, ctx.2)?;
    let mut up = json!({"type": "keyUp", "key": k.key, "code": k.code});
    set_common(&mut up);
    ctx.0.call(&ctx.1, "Input.dispatchKeyEvent", up, ctx.2)?;
    Ok(())
}

/// chromedp.Navigate: Page.navigate, then wait for the load event of the new document.
fn navigate_and_wait(ctx: &Ctx, url: &str) -> anyhow::Result<()> {
    let sub = ctx.0.subscribe(&ctx.1);
    let res = ctx.0.call(&ctx.1, "Page.navigate", json!({"url": url}), ctx.2)?;
    let err_text = str_of(&res, "errorText");
    if !err_text.is_empty() {
        anyhow::bail!("page load error {err_text}");
    }
    let loader = str_of(&res, "loaderId");
    if loader.is_empty() {
        return Ok(()); // same-document navigation fires no load event
    }
    let frame = str_of(&res, "frameId");
    let (mut has_init, mut req) = (false, String::new());
    let mut load_err: Option<String> = None;
    loop {
        let Some(left) = ctx.2.left() else { return Err(CdpError::Timeout.into()) };
        let (m, p) = match sub.rx.recv_timeout(left) {
            Ok(ev) => ev,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => return Err(CdpError::Timeout.into()),
            Err(_) => return Err(CdpError::Closed.into()),
        };
        match m.as_str() {
            "Network.requestWillBeSent" if str_of(&p, "loaderId") == loader && str_of(&p, "type") == "Document" => {
                req = str_of(&p, "requestId");
            }
            "Network.loadingFailed" if !req.is_empty() && str_of(&p, "requestId") == req => {
                load_err = Some(str_of(&p, "errorText"));
                if p["canceled"].as_bool() == Some(true) {
                    break;
                }
            }
            "Page.lifecycleEvent" if str_of(&p, "frameId") == frame && str_of(&p, "name") == "init" => has_init = true,
            "Page.loadEventFired" if has_init => break,
            "Page.frameStoppedLoading" if has_init && str_of(&p, "frameId") == frame => break,
            _ => {}
        }
    }
    match load_err {
        Some(e) => anyhow::bail!("page load error {e}"),
        None => Ok(()),
    }
}

// bfcache restores and #anchor moves fire no load event
fn history_step(ctx: &Ctx, delta: i64, timeout: Duration) -> anyhow::Result<()> {
    let hist = ctx.0.call(&ctx.1, "Page.getNavigationHistory", json!({}), ctx.2)?;
    let to = hist["currentIndex"].as_i64().unwrap_or(0) + delta;
    let entries = hist["entries"].as_array().cloned().unwrap_or_default();
    if to < 0 || to as usize >= entries.len() {
        anyhow::bail!("there is no page to go to in that direction");
    }
    ctx.0.call(&ctx.1, "Page.navigateToHistoryEntry", json!({"entryId": entries[to as usize]["id"]}), ctx.2)?;
    let wait = Deadline(std::cmp::min(ctx.2 .0, std::time::Instant::now() + timeout));
    let wctx: Ctx = (ctx.0.clone(), ctx.1.clone(), wait);
    loop {
        if settled(&wctx, to) {
            return Ok(());
        }
        if wait.left().is_none() {
            return Err(CdpError::Timeout.into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn settled(ctx: &Ctx, index: i64) -> bool {
    let Ok(h) = ctx.0.call(&ctx.1, "Page.getNavigationHistory", json!({}), ctx.2) else { return false };
    if h["currentIndex"].as_i64() != Some(index) {
        return false;
    }
    matches!(
        ctx.0.call(&ctx.1, "Runtime.evaluate", json!({"expression": "document.readyState", "returnByValue": true}), ctx.2),
        Ok(r) if r["result"]["value"].as_str() == Some("complete")
    )
}

/// Go's pngContent: an MCP image content block.
pub fn png_content(data: &[u8]) -> Value {
    json!({"type": "image", "data": base64::engine::general_purpose::STANDARD.encode(data), "mimeType": "image/png"})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_text_forms() {
        assert_eq!(remote_text(&json!({"type": "string", "value": "hi"})), "hi");
        assert_eq!(remote_text(&json!({"type": "number", "value": 3})), "3");
        assert_eq!(remote_text(&json!({"unserializableValue": "NaN"})), "NaN");
        assert_eq!(remote_text(&json!({"description": "Object"})), "Object");
    }

    #[test]
    fn ax_nodes_states() {
        let n = ax_nodes(&[json!({
            "nodeId": "5", "parentId": "1", "ignored": false, "role": {"type": "role", "value": "checkbox"},
            "name": {"value": "OK"}, "backendDOMNodeId": 9, "childIds": ["6"],
            "properties": [{"name": "checked", "value": {"value": "true"}}, {"name": "disabled", "value": {"value": false}},
                            {"name": "level", "value": {"value": 2}}]
        })]);
        assert_eq!(n[0].states, vec!["checked".to_string()]);
        assert_eq!(n[0].level, "2");
        assert_eq!(n[0].backend, 9);
        assert_eq!(n[0].children, vec!["6".to_string()]);
    }

    /// End-to-end against a real Chrome, if installed.
    #[test]
    #[ignore = "needs Google Chrome; run with --ignored"]
    fn live_chrome() {
        let dir = std::env::temp_dir().join(format!("sbb-{}", std::process::id()));
        let host: BrowserHost<u32> = BrowserHost::new(Some(dir.clone()), Arc::new(|_| {}));
        let (sb, r) = host.session(&1);
        r.unwrap();
        let page = "data:text/html,<title>T</title><h1>Hi</h1><button onclick=\"document.title='clicked'\">go</button><input aria-label=q><script>console.log('yo')</script>";
        let line = sb.navigate(page).unwrap();
        assert!(line.starts_with("Title: T\nURL: data:"), "{line}");
        let snap = sb.snapshot().unwrap();
        assert!(snap.contains("heading \"Hi\" level=1"), "{snap}");
        assert!(snap.contains("[ref=e1]"), "{snap}");
        sb.type_text("e2", "cats", false).unwrap();
        let line = sb.click("e1").unwrap();
        assert!(line.starts_with("Title: clicked"), "{line}");
        assert!(sb.console().contains("log: yo"), "{}", sb.console());
        let png = sb.screenshot().unwrap();
        assert_eq!(&png[1..4], b"PNG");
        host.close(&1);
        host.shutdown();
        let _ = std::fs::remove_dir_all(dir);
    }
}
