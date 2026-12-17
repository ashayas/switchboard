//! Port of the logic in link.go: switchboard://install links and handing them to a running copy.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;

use crate::gourl;

pub const LINK_SCHEME: &str = "switchboard";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstallLink {
    pub kind: String,
    pub id: String,
}

fn gallery_id() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$").unwrap())
}

pub fn parse_install_link(raw: &str) -> Result<InstallLink, String> {
    let u = match gourl::parse(raw.trim()) {
        Ok(u) if u.scheme == LINK_SCHEME => u,
        _ => return Err(format!("{} is not a switchboard:// link", go_quote(raw))),
    };
    if u.host != "install" || !u.path.trim_matches('/').is_empty() {
        return Err(format!("switchboard://{}{} is not a link Switchboard knows", u.host, u.path));
    }
    let mut l = InstallLink::default();
    for k in ["theme", "animation"] {
        let vs = gourl::query_values(&u.raw_query, k);
        if vs.is_empty() {
            continue;
        }
        if !l.kind.is_empty() || vs.len() > 1 {
            return Err("an install link names one theme or one animation".into());
        }
        l = InstallLink { kind: k.into(), id: vs[0].clone() };
    }
    if l.kind.is_empty() {
        return Err("an install link needs ?theme=<id> or ?animation=<id>".into());
    }
    if !gallery_id().is_match(&l.id) {
        return Err(format!("{} is not a gallery id", go_quote(&l.id)));
    }
    Ok(l)
}

fn go_quote(s: &str) -> String {
    sb_browser::outline::go_quote(s)
}

/// The first switchboard:// argument.
pub fn link_arg(args: &[String]) -> String {
    args.iter().find(|a| a.starts_with(&format!("{LINK_SCHEME}://"))).cloned().unwrap_or_default()
}

/// The args to relaunch with: everything but links (main.go relaunchArgs).
pub fn relaunch_args(args: &[String]) -> Vec<String> {
    args.iter().filter(|a| link_arg(std::slice::from_ref(a)).is_empty()).cloned().collect()
}

pub fn link_socket(state_path: &str) -> PathBuf {
    Path::new(state_path).parent().unwrap_or(Path::new(".")).join("link.sock")
}

/// Hands a link to the copy that is already running; true when it took it.
#[cfg(unix)]
pub fn send_link(state_path: &str, link: &str) -> bool {
    use std::os::unix::net::UnixStream;
    let Ok(mut c) = UnixStream::connect(link_socket(state_path)) else { return false };
    let _ = c.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = c.set_write_timeout(Some(Duration::from_secs(2)));
    if writeln!(c, "{link}").is_err() {
        return false;
    }
    let mut ok = String::new();
    let _ = BufReader::new(c).read_line(&mut ok);
    ok.trim() == "ok"
}

/// Listens for links from later launches; `open` gets each line (Hub.openLink).
#[cfg(unix)]
pub fn listen_links(state_path: &str, open: std::sync::Arc<dyn Fn(&str) + Send + Sync>) {
    use std::os::unix::net::UnixListener;
    let path = link_socket(state_path);
    let _ = std::fs::remove_file(&path);
    let l = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("install links from other processes: {e}");
            return;
        }
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { return };
            let open = open.clone();
            std::thread::spawn(move || {
                let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = c.set_write_timeout(Some(Duration::from_secs(5)));
                let mut line = String::new();
                let Ok(mut r) = c.try_clone().map(BufReader::new) else { return };
                if r.read_line(&mut line).is_err() && line.is_empty() {
                    return;
                }
                if line.is_empty() {
                    return;
                }
                open(&line);
                let _ = writeln!(c, "ok");
            });
        }
    });
}

/// Which settings tab a link opens (View.showLink).
pub fn link_tab(kind: &str) -> &'static str {
    match kind {
        "theme" => "Appearance",
        "animation" => "Animations",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_links_name_one_theme_or_one_animation() {
        for (raw, kind, id) in [
            ("switchboard://install?theme=solarized-dark", "theme", "solarized-dark"),
            ("switchboard://install?animation=cat_2", "animation", "cat_2"),
            ("switchboard://install/?theme=a.b", "theme", "a.b"),
        ] {
            assert_eq!(parse_install_link(raw), Ok(InstallLink { kind: kind.into(), id: id.into() }), "{raw}");
        }
        for raw in [
            "https://install?theme=x",
            "switchboard://remove?theme=x",
            "switchboard://install",
            "switchboard://install?theme=a&animation=b",
            "switchboard://install?theme=a&theme=b",
            "switchboard://install?theme=../../etc",
            "switchboard://install?theme=",
            "switchboard://install/extra?theme=x",
        ] {
            assert!(parse_install_link(raw).is_err(), "{raw} parsed as {:?}", parse_install_link(raw));
        }
    }

    #[test]
    fn link_args() {
        let args: Vec<String> = ["-demo", "switchboard://install?theme=x", "y"].iter().map(|s| s.to_string()).collect();
        assert_eq!(link_arg(&args), "switchboard://install?theme=x");
        assert_eq!(relaunch_args(&args), vec!["-demo", "y"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_second_launch_hands_its_link_to_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state.json").to_string_lossy().into_owned();
        assert!(!send_link(&state, "switchboard://install?theme=x"), "sent with nobody listening");
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let tx = parking_lot::Mutex::new(tx);
        listen_links(&state, std::sync::Arc::new(move |l: &str| {
            let _ = tx.lock().send(l.to_string());
        }));
        assert!(send_link(&state, "switchboard://install?theme=x"));
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap().trim(), "switchboard://install?theme=x");
    }
}
