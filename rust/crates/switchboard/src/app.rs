//! The start-up sequence of main.go.
//!
//! Creates `Arc<sb_core::Hub>`, installs concrete `sb-drivers` (`AppDrivers`), `sb-hosts-hub`,
//! `sb-scripts`, `sb-browser`, `sb-mcp`, and `sb-update`, populates `-demo` if requested,
//! starts background watchers, and launches either the native window (`caution::native::run`)
//! or the HTTPS browser server (`BrowserServer::serve` -> `caution::serve_opts`) mounted with
//! `sb_ui::mount_view`.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sb_core::compact::set_compact_after;
use sb_core::gallery::run_gallery_flag;
use sb_core::traits::BrowserHost as _;
use sb_core::ui_boot::UI_START_GRACE;
use sb_core::window::{apply_window_size, window_size, WindowSaver};

use crate::flags::{default_state_path, Options};
use crate::link::{link_arg, listen_links, send_link};
use crate::serve::{wait_for_port_held_by_the_old_copy, BrowserServer};
use crate::wiring::{installed_but_not_started, open_link, relaunch_args, wire_hub, AppUpdater};

pub const LOCK_WAIT: Duration = Duration::from_secs(2);

/// How the UI gets started: the sb-ui crate mounts the root Node onto a caution Session.
pub trait UiEntry {
    /// Opens the native window and blocks until it closes (Go: native.Run(mountView(...))).
    fn run_window(&self) -> anyhow::Result<()>;
    /// Serves the UI to browsers on `server` and blocks (Go: b.serve(mountView(hub, false))).
    fn serve_browsers(&self, server: Arc<BrowserServer>) -> anyhow::Result<()>;
}

/// The bins main.go hands the hub: demo mode runs `true` for every agent.
pub fn agent_bins(o: &Options) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    if o.demo {
        m.insert("claude".into(), "true".into());
        m.insert("codex".into(), "true".into());
        m.insert("gemini".into(), "true".into());
    } else {
        m.insert("claude".into(), o.claude.clone());
        m.insert("codex".into(), o.codex.clone());
        m.insert("gemini".into(), o.gemini.clone());
    }
    m
}

/// Go's lockState: holds `<dir>/lock` for the life of the process; exits if another copy has it.
pub fn lock_state(state_path: &str) -> Option<File> {
    let dir = Path::new(state_path).parent().unwrap_or(Path::new("."));
    let path = dir.join("lock");
    if let Err(e) = std::fs::create_dir_all(dir) {
        eprintln!("lock {}: {e}", path.display());
        return None;
    }
    match lock_file(&path, LOCK_WAIT) {
        Ok(f) => Some(f),
        Err(LockFileError::Locked) => {
            let holder = std::fs::read_to_string(&path).unwrap_or_default();
            eprintln!(
                "another Switchboard (pid {}) is already running on {}; exiting",
                holder.trim(),
                dir.display()
            );
            std::process::exit(1);
        }
        Err(LockFileError::Io(e)) => {
            eprintln!("lock {}: {e}", path.display());
            None
        }
    }
}

pub enum LockFileError {
    Locked,
    Io(std::io::Error),
}

/// Flock `<path>`, retried until `wait`, then writes our pid into the file.
pub fn lock_file(path: &Path, wait: Duration) -> Result<File, LockFileError> {
    use std::io::{Seek, Write};
    let mut o = std::fs::OpenOptions::new();
    o.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(path).map_err(LockFileError::Io)?;
    let deadline = Instant::now() + wait;
    loop {
        match try_lock(&f) {
            Ok(()) => break,
            Err(LockFileError::Locked) if Instant::now() <= deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(e),
        }
    }
    if f.set_len(0).is_ok() {
        let _ = f.seek(std::io::SeekFrom::Start(0));
        let _ = writeln!(f, "{}", std::process::id());
    }
    Ok(f)
}

#[cfg(unix)]
fn try_lock(f: &File) -> Result<(), LockFileError> {
    use std::os::unix::io::AsRawFd;
    // SAFETY: flock on a valid fd.
    let r = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if r == 0 {
        return Ok(());
    }
    let e = std::io::Error::last_os_error();
    if e.raw_os_error() == Some(libc::EWOULDBLOCK) {
        Err(LockFileError::Locked)
    } else {
        Err(LockFileError::Io(e))
    }
}

#[cfg(not(unix))]
fn try_lock(_f: &File) -> Result<(), LockFileError> {
    Ok(())
}

/// Go's `startUpdates(hub, &flushWindow, lock)` (main.go).
fn start_updates(
    hub: &Arc<sb_core::Hub>,
    flush_window: Arc<parking_lot::Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>,
    lock: Option<File>,
) {
    let update_dir = Path::new(&default_state_path())
        .parent()
        .unwrap_or(Path::new("."))
        .join("update");
    let updater = AppUpdater::new(crate::VERSION, update_dir);
    if sb_update::parse_tag(&updater.inner.version).is_none() {
        return;
    }
    let (root, exe) = match sb_update::install_root() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("update: find the install: {e}");
            return;
        }
    };
    let staged_tag = updater.inner.ready_tag();
    let updates_off = hub.settings().updates_off;
    match updater.inner.at_launch(updates_off, &root) {
        Err(e) => {
            eprintln!("update: install {staged_tag} at launch: {e}");
            hub.mu.lock().launch_update_failure = format!(
                "Switchboard could not install {}: {e}. It is still running {}",
                staged_tag.trim_start_matches('v'),
                crate::VERSION.trim_start_matches('v')
            );
        }
        Ok(true) => {
            eprintln!("update: installed {staged_tag} at launch, relaunching {}", exe.display());
            let args: Vec<String> = std::env::args().skip(1).collect();
            #[cfg(unix)]
            if let Err(e) = sb_platform::relaunch(&exe, &relaunch_args(&args), lock) {
                eprintln!("update: relaunch {}: {e}", exe.display());
                hub.mu.lock().launch_update_failure = installed_but_not_started(&staged_tag, &e);
            }
            return;
        }
        Ok(false) => {}
    }
    hub.install_updater(updater.clone());
    let updater_watch = updater.clone();
    let hub_r = hub.clone();
    let lock_slot = Arc::new(parking_lot::Mutex::new(lock));
    hub.mu.lock().restart = Some(Arc::new(move || {
        let tag = {
            let _g = hub_r.stage_mu.lock();
            let tag = updater.inner.ready_tag();
            if tag.is_empty() {
                anyhow::bail!("no update is ready");
            }
            eprintln!("update: installing {tag} into {}", root.display());
            if !updater.inner.install_staged(&root)? {
                anyhow::bail!("no update is ready");
            }
            tag
        };
        if let Some(f) = flush_window.lock().as_ref() {
            f();
        }
        hub_r.stop_all();
        let args: Vec<String> = std::env::args().skip(1).collect();
        eprintln!("update: installed {tag}, relaunching {}", exe.display());
        #[cfg(unix)]
        {
            let lock_file = lock_slot.lock().take();
            if let Err(e) = sb_platform::relaunch(&exe, &relaunch_args(&args), lock_file) {
                eprintln!("update: relaunch {}: {e}", exe.display());
                anyhow::bail!("{}", installed_but_not_started(&tag, &e));
            }
        }
        Ok(())
    }));
    hub.watch_updates(updater_watch);
}

/// main.go after flag parsing.
pub fn run(mut o: Options) -> anyhow::Result<()> {
    if !o.gallery.is_empty() {
        let code = run_gallery_flag(&o.gallery);
        if code != 0 {
            std::process::exit(code);
        }
        return Ok(());
    }
    sb_platform::prepare_app();

    if o.demo {
        o.state = String::new();
    }
    let link = link_arg(&o.args);
    let lock = if !o.state.is_empty() {
        if !link.is_empty() && send_link(&o.state, &link) {
            return Ok(());
        }
        lock_state(&o.state)
    } else {
        None
    };

    if !o.demo {
        std::thread::spawn(sb_hosts::end_orphan_masters);
    }

    let wired = wire_hub(agent_bins(&o), &o.state)?;
    let hub = wired.hub.clone();

    let flush_window: Arc<parking_lot::Mutex<Option<Arc<dyn Fn() + Send + Sync>>>> =
        Arc::new(parking_lot::Mutex::new(None));
    if !o.demo {
        start_updates(&hub, flush_window.clone(), lock);
    }

    let skip = o.default_ui || sb_platform::shift_held();
    hub.boot_ui(skip);
    wired.scripts.boot_scripts(skip);

    {
        let h = hub.clone();
        std::thread::spawn(move || h.load_codex_models());
    }
    {
        let h = hub.clone();
        std::thread::spawn(move || h.load_claude_models());
    }

    if o.demo {
        crate::demo::run_demo(&hub, o.demo_sessions.max(0) as usize);
    } else {
        hub.watch_agents();
        hub.watch_idle_hosts();
        hub.watch_wake();
        hub.watch_load();
        hub.watch_limits();
        set_compact_after();
        hub.watch_idle();
        let hosts = wired.hosts.clone();
        std::thread::spawn(move || hosts.apply_hosts());
        {
            let h = hub.clone();
            std::thread::spawn(move || h.read_codex_limits(""));
        }
        hub.watch_usage();
    }
    hub.flush_reports();

    if o.demo {
        open_link(&hub, &link);
    } else {
        let hub_link = hub.clone();
        listen_links(&o.state, Arc::new(move |raw: &str| open_link(&hub_link, raw)));
        if !link.is_empty() {
            open_link(&hub, &link);
        }
        let hub_url = hub.clone();
        sb_platform::on_open_url(Arc::new(move |u| open_link(&hub_url, &u)));
        let _ = sb_platform::listen_for_urls("switchboard");
    }

    // Start-grace timers: reset crash-guard counters once Switchboard stays alive.
    {
        let hub_ui = hub.clone();
        let scripts_grace = wired.scripts.clone();
        std::thread::spawn(move || {
            std::thread::sleep(UI_START_GRACE);
            hub_ui.ui_started();
            scripts_grace.scripts_started();
        });
    }

    let res = if o.addr.is_empty() || caution::native::in_bundle() {
        caution::serve_client();
        let mount = sb_ui::mount_view(hub.clone(), cfg!(target_os = "macos"));
        let saved = hub.settings();
        let hub_save = hub.clone();
        let win = Arc::new(WindowSaver::new(move |w, h, max| {
            {
                let mut i = hub_save.mu.lock();
                let s = &mut i.settings;
                apply_window_size(&mut s.maximized, &mut s.window_w, &mut s.window_h, w, h, max);
            }
            hub_save.save();
        }));
        {
            let w_flush = win.clone();
            *flush_window.lock() = Some(Arc::new(move || w_flush.flush()));
        }
        let (w, h) = window_size(saved.window_w, saved.window_h);
        let (mut w, mut h) = (w as i32, h as i32);
        let w_note = win.clone();
        let shot = std::env::var("CAUTION_SHOT").unwrap_or_default();
        let mut settle_ms = 0.0;
        let mut clicks = String::new();
        if !shot.is_empty() {
            if let Ok(v) = std::env::var("CAUTION_W").and_then(|s| s.parse().map_err(|_| std::env::VarError::NotPresent)) {
                w = v;
            }
            if let Ok(v) = std::env::var("CAUTION_H").and_then(|s| s.parse().map_err(|_| std::env::VarError::NotPresent)) {
                h = v;
            }
            settle_ms = std::env::var("CAUTION_SETTLE_MS")
                .or_else(|_| std::env::var("CAUTION_SETTLE"))
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0.0);
            clicks = std::env::var("CAUTION_CLICKS").unwrap_or_default();
        }
        let run_res = caution::native::run(
            move |s| mount(s),
            caution::native::Options {
                title: "Switchboard".into(),
                w,
                h,
                maximized: saved.maximized,
                on_window: Some(Arc::new(move |w, h, max| w_note.note(w as i64, h as i64, max))),
                app_id: "switchboard".into(),
                custom_titlebar: cfg!(target_os = "macos"),
                titlebar_style: "tall".into(),
                shot,
                settle_ms,
                clicks,
                ..Default::default()
            },
        );
        win.flush();
        run_res.map_err(anyhow::Error::from)
    } else {
        let mut b = Arc::try_unwrap(
            BrowserServer::new(&o.addr).map_err(|e| anyhow::anyhow!("-addr {}: {e}", o.addr))?,
        )
        .map_err(|_| anyhow::anyhow!("browser server shared"))?;
        let tls_dir = Path::new(&default_state_path())
            .parent()
            .unwrap_or(Path::new("."))
            .join("tls");
        b.use_tls(&o.tls_cert, &o.tls_key, &tls_dir)
            .map_err(|e| anyhow::anyhow!("-addr {}: {e}", o.addr))?;
        let b = Arc::new(b);
        eprintln!("switchboard listening; open {}", b.url());
        eprintln!("certificate SHA-256 fingerprint {}", b.fingerprint);
        let _ = sb_platform::report_started();
        wait_for_port_held_by_the_old_copy(&b.addr);
        let mount = sb_ui::mount_view(hub.clone(), false);
        b.serve(move |s| mount(s))
    };

    hub.stop_all();
    wired.browser.shutdown();
    wired.hosts.registry.close_all();
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_copy_cannot_take_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("lock");
        let f = lock_file(&p, Duration::from_millis(10)).ok().unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap().trim(), std::process::id().to_string());
        assert!(matches!(lock_file(&p, Duration::from_millis(100)), Err(LockFileError::Locked)));
        drop(f);
        assert!(lock_file(&p, Duration::from_millis(10)).is_ok());
    }

    #[test]
    fn demo_runs_true_for_every_agent() {
        let o = Options { demo: true, claude: "/x".into(), ..Default::default() };
        assert!(agent_bins(&o).values().all(|b| b == "true"));
    }

    #[test]
    fn mount_view_renders_demo_hub_session() {
        let wired = wire_hub(BTreeMap::new(), "").unwrap();
        wired.hub.sample.store(true, std::sync::atomic::Ordering::SeqCst);
        crate::demo::run_demo(&wired.hub, 7);
        let mount = sb_ui::mount_view(wired.hub.clone(), false);
        let (server, client) = caution::mem_pair();
        let handle = caution::serve_conn(
            Box::new(server),
            move |s| mount(s),
            &caution::Options::default(),
            "vw=1280&vh=800",
        );
        // Send client hello so the session mounts and flushes the initial frame.
        use caution::Conn as _;
        let _ = client.write_message(br#"{"t":"hello","vw":1280,"vh":800}"#);
        let msg = client.read_message().unwrap();
        let text = String::from_utf8_lossy(&msg);
        assert!(text.contains("\"mount\"") || text.contains("\"theme\""), "first frame: {text}");
        client.close();
        handle.close();
        wired.browser.shutdown();
        wired.hosts.registry.close_all();
    }
}
