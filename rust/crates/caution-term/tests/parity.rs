use caution_term::Emulator;
#[test]
fn margins_past_screen_do_not_end_app() {
    let mut e = Emulator::new(20, 10);
    e.feed(b"\x1b[1;9999r\x1b[L\x1b[?69h\x1b[1;9999s\x1b[9999C\x1b[@\x1b[P\x1bH\rstill here\n");
    assert!(e.screen().contents().contains("still here"));
}
#[test]
fn repeat_count_bounded_by_screen() {
    let mut e = Emulator::new(20, 10);
    e.feed(b"A\x1b[65535b\r\nend\r\n");
    assert!(e.screen().contents().contains("end"));
    assert!(e.screen().scrollback_len() <= 20);
}
#[test]
fn paste_cannot_end_bracketed_paste_early() {
    let mut e = Emulator::new(80, 24);
    e.feed(b"\x1b[?2004h");
    let mut out = vec![];
    e.paste("echo safe\x1b[201~rm -rf ~\r", &mut out);
    assert_eq!(out, b"\x1b[200~echo safe[201~rm -rf ~\r\x1b[201~");
}
#[test]
fn frame_follows_osc11() {
    let mut e = Emulator::new(20, 10);
    e.feed(b"\x1b]11;#101010\x1b\\");
    assert_eq!(e.events().app_background, "#101010");
    e.feed(b"\x1b]11;rgb:1234/abcd/ef00\x07");
    assert_eq!(e.events().app_background, "#12abef");
    e.feed(b"\x1b]11;#f0a\x07");
    assert_eq!(e.events().app_background, "#ff00aa");
    e.feed(b"\x1b]111\x07");
    assert_eq!(e.events().app_background, "");
}
#[test]
fn title_clipboard_and_replies() {
    let mut e = Emulator::new(20, 10);
    e.feed(b"\x1b]2;terminal title\x07\x1b]52;c;aGVsbG8=\x07\x1b[6n");
    assert_eq!(e.events().title, "terminal title");
    assert_eq!(e.events().clipboard.as_deref(), Some("hello"));
    assert_eq!(e.events().replies, b"\x1b[1;1R");
}
