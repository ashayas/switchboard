use std::io::Write;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Press,
    Release,
    Drag,
    Motion,
    Wheel,
}
#[derive(Clone, Copy, Debug)]
pub struct Mouse {
    pub kind: Kind,
    pub x: i32,
    pub y: i32,
    pub button: i32,
    pub dy: i32,
    pub shift: bool,
    pub ctrl: bool,
}
/// Returns false when local selection/scrolling should handle the event.
pub fn encode(s: &vt100::Screen, m: Mouse, out: &mut Vec<u8>) -> bool {
    use vt100::{MouseProtocolEncoding as E, MouseProtocolMode as M};
    out.clear();
    let mode = s.mouse_protocol_mode();
    if m.shift || mode == M::None {
        return false;
    }
    if (m.kind == Kind::Release && mode == M::Press)
        || (m.kind == Kind::Drag && !matches!(mode, M::ButtonMotion | M::AnyMotion))
        || (m.kind == Kind::Motion && mode != M::AnyMotion)
    {
        return true;
    }
    let button = match m.button {
        1 => 0,
        2 => 1,
        3 => 2,
        _ => 3,
    };
    let count = if m.kind == Kind::Wheel {
        m.dy.unsigned_abs().min(10)
    } else {
        1
    };
    for _ in 0..count {
        let mut code = if m.kind == Kind::Wheel {
            if m.dy < 0 {
                64
            } else {
                65
            }
        } else {
            button
        };
        if matches!(m.kind, Kind::Drag | Kind::Motion) {
            code |= 32;
        }
        if m.ctrl {
            code |= 16;
        }
        let x = m.x.max(0) + 1;
        let y = m.y.max(0) + 1;
        match s.mouse_protocol_encoding() {
            E::Sgr => {
                let _ = write!(
                    out,
                    "\x1b[<{code};{x};{y}{}",
                    if m.kind == Kind::Release { 'm' } else { 'M' }
                );
            }
            enc => {
                if m.kind == Kind::Release {
                    code = 3 + if m.ctrl { 16 } else { 0 };
                }
                out.extend_from_slice(b"\x1b[M");
                for n in [code + 32, x + 32, y + 32] {
                    if enc == E::Utf8 {
                        let mut b = [0; 4];
                        out.extend_from_slice(
                            char::from_u32(n as u32)
                                .unwrap_or('\u{fffd}')
                                .encode_utf8(&mut b)
                                .as_bytes(),
                        );
                    } else {
                        out.push(n.min(255) as u8);
                    }
                }
            }
        }
    }
    true
}
