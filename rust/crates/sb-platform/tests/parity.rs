static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock_serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

use sb_platform::*;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    time::{Duration, Instant},
};
#[test]
fn lock_file_refuses_a_second_holder_until_the_first_closes() {
    let _serial = lock_serial();
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("lock");
    let f = lock_file(&p, Duration::ZERO).unwrap();
    assert_eq!(
        lock_file(&p, Duration::ZERO).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!(
        fs::read_to_string(&p).unwrap().trim(),
        std::process::id().to_string()
    );
    drop(f);
    drop(lock_file(p, Duration::ZERO).unwrap())
}
#[test]
fn lock_file_waits_for_a_holder_that_lets_go() {
    let _serial = lock_serial();
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("lock");
    let f = lock_file(&p, Duration::ZERO).unwrap();
    let h = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        drop(f)
    });
    drop(lock_file(p, Duration::from_secs(2)).unwrap());
    h.join().unwrap()
}
#[test]
fn lock_file_is_freed_when_the_holder_is_killed() {
    let _serial = lock_serial();
    use std::io::{BufRead, BufReader};
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("lock");
    let mut c = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "lock_holder_helper", "--nocapture"])
        .env("SB_LOCK_TEST", &p)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut r = BufReader::new(c.stdout.take().unwrap());
    loop {
        let mut s = String::new();
        assert_ne!(r.read_line(&mut s).unwrap(), 0);
        if s.trim() == "locked" {
            break;
        }
    }
    assert_eq!(
        lock_file(&p, Duration::ZERO).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    c.kill().unwrap();
    c.wait().unwrap();
    drop(lock_file(p, Duration::ZERO).unwrap())
}
#[test]
fn lock_holder_helper() {
    let _serial = lock_serial();
    if let Some(p) = std::env::var_os("SB_LOCK_TEST") {
        let _f = lock_file(p, Duration::ZERO).unwrap();
        println!("locked");
        std::thread::sleep(Duration::from_secs(60));
    }
}
#[test]
fn the_log_is_private_and_an_old_world_readable_log_is_fixed() {
    let _serial = lock_serial();
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("switchboard/log");
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::set_permissions(p.parent().unwrap(), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(&p, "Don't panic\n").unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
    drop(open_log(&p, true).unwrap());
    assert_eq!(
        fs::metadata(&p).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(p.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    )
}
#[test]
fn a_shared_log_dir_keeps_its_mode() {
    let _serial = lock_serial();
    let d = tempfile::tempdir().unwrap();
    fs::set_permissions(d.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let p = d.path().join("Switchboard.log");
    drop(open_log(&p, false).unwrap());
    assert_eq!(fs::metadata(p).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(
        fs::metadata(d.path()).unwrap().permissions().mode() & 0o777,
        0o755
    )
}
fn script(p: &std::path::Path, s: &str) {
    fs::write(p, s).unwrap();
    fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap()
}
#[test]
fn an_app_opened_from_finder_finds_agents_on_the_login_shells_path() {
    let _serial = lock_serial();
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("fakesh");
    script(
        &p,
        "#!/bin/sh\necho 'Share and enjoy'\nPATH=/Users/arthur/.local/bin:/usr/bin\neval \"$2\"\n",
    );
    assert_eq!(
        login_path(p.to_str().unwrap()),
        "/Users/arthur/.local/bin:/usr/bin"
    );
    assert_eq!(login_path(d.path().join("missing").to_str().unwrap()), "")
}
#[test]
fn login_path_hang() {
    let _serial = lock_serial();
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("marvin");
    let pid = d.path().join("towel");
    script(
        &p,
        &format!(
            "#!/bin/sh\nsleep 100 &\necho $! > {}\nsleep 100\n",
            pid.display()
        ),
    );
    let start = Instant::now();
    assert_eq!(
        login_path_timeout(p.to_str().unwrap(), Duration::from_millis(1500)),
        ""
    );
    assert!(start.elapsed() < Duration::from_secs(10));
    let pid: i32 = fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
    struct KillOnDrop(i32);
    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            if self.0 > 0 {
                unsafe {
                    libc::kill(self.0, libc::SIGKILL);
                }
            }
        }
    }
    let mut guard = KillOnDrop(pid);
    for _ in 0..50 {
        if unsafe { libc::kill(pid, 0) } != 0 {
            guard.0 = 0;
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("shell child {pid} still running")
}
#[test]
fn relaunch_handover() {
    let _serial = lock_serial();
    let d = tempfile::tempdir().unwrap();
    let lock_path = d.path().join("heart-of-gold.lock");
    let lock = lock_file(&lock_path, Duration::ZERO).unwrap();
    let p = d.path().join("child");
    script(
        &p,
        "#!/bin/sh\necho $$ > \"$SWITCHBOARD_STARTED_FILE\"\nsleep 1\n",
    );
    let mut called = false;
    relaunch_with(&p, &[], Some(lock), Duration::from_secs(2), |c| {
        assert_eq!(c, 0);
        called = true
    })
    .unwrap();
    assert!(called);
    // Lock must have been released before child started.
    drop(lock_file(&lock_path, Duration::ZERO).unwrap());
}

#[test]
fn linux_desktop_url_helpers() {
    assert_eq!(desktop_quote("/usr/bin/switchboard"), "/usr/bin/switchboard");
    assert_eq!(
        desktop_quote(r#"/opt/My App/sb"$`\"#),
        r#""/opt/My App/sb\\"\\$\\`\\\\""#
    );
    let created = with_default_app("", "x-scheme-handler/sb", "sb.desktop");
    assert_eq!(created, "[Default Applications]\nx-scheme-handler/sb=sb.desktop\n");
    let replaced = with_default_app(&created, "x-scheme-handler/sb", "sb2.desktop");
    assert_eq!(replaced, "[Default Applications]\nx-scheme-handler/sb=sb2.desktop\n");
    let inserted = with_default_app(
        "[Default Applications]\ntext/plain=vim.desktop\n",
        "x-scheme-handler/sb",
        "sb.desktop",
    );
    assert_eq!(
        inserted,
        "[Default Applications]\nx-scheme-handler/sb=sb.desktop\ntext/plain=vim.desktop\n"
    );
}
#[test]
fn relaunch_quit() {
    let _serial = lock_serial();
    let d = tempfile::tempdir().unwrap();
    for (status, body) in [(42, "exit 42"), (43, "sleep .2; exit 43")] {
        let p = d.path().join("child");
        script(&p, &format!("#!/bin/sh\n{body}\n"));
        let start = Instant::now();
        let err = relaunch_with(&p, &[], None, Duration::from_secs(60), |_| panic!("exited"))
            .unwrap_err();
        assert!(err.to_string().contains(&status.to_string()));
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}
