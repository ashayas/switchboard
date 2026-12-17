#[cfg(unix)]
#[test]
fn pty_drains_and_reaps_child() {
    use caution_term::{Options, Term};
    use std::time::{Duration, Instant};
    let mut term = Term::spawn(
        &Options {
            argv: vec![
                "/bin/sh".into(),
                "-c".into(),
                "printf 'hello'; stty size".into(),
            ],
            ..Default::default()
        },
        81,
        7,
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let text = term.emulator.lock().unwrap().screen().contents();
        if text.contains("hello7 81") {
            break;
        }
        assert!(Instant::now() < deadline, "PTY output: {text:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
    while !term.exited().unwrap() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
}
