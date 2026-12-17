//! Borrowed view adapter: SDK implementations consume damaged rows directly.
//! No owned run vectors or strings are built by this presentation boundary.
use crate::Emulator;
pub trait GridSink {
    fn row(&mut self, y: u16, screen: &vt100::Screen);
    fn cursor(&mut self, x: u16, y: u16, visible: bool, style: vt100::CursorStyle);
}
pub fn present(emu: &mut Emulator, sink: &mut impl GridSink) {
    emu.render(|y, screen| sink.row(y, screen));
    let s = emu.screen();
    let (y, x) = s.cursor_position();
    sink.cursor(
        x,
        y,
        !s.hide_cursor() && s.scrollback() == 0,
        s.cursor_style(),
    );
}
