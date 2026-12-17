use std::fmt::Write;
#[derive(Default, Debug)]
pub struct Input<'a> {
    pub key: &'a str,
    pub text: &'a str,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}
/// Append cterm's exact key encoding to reusable caller storage.
pub fn encode_key(i: &Input<'_>, app: bool, out: &mut String) {
    out.clear();
    if !i.text.is_empty() {
        out.push_str(i.text);
        return;
    }
    let m = 1 + i.shift as u8 + 2 * i.alt as u8 + 4 * i.ctrl as u8;
    let arrow = match i.key {
        "Up" => Some('A'),
        "Down" => Some('B'),
        "Right" => Some('C'),
        "Left" => Some('D'),
        "Home" => Some('H'),
        "End" => Some('F'),
        _ => None,
    };
    if let Some(c) = arrow {
        if m > 1 {
            write!(out, "\x1b[1;{m}{c}").unwrap();
        } else {
            write!(out, "\x1b{}{c}", if app { 'O' } else { '[' }).unwrap();
        }
        return;
    }
    let n = match i.key {
        "Insert" => 2,
        "Delete" => 3,
        "PageUp" => 5,
        "PageDown" => 6,
        "F5" => 15,
        "F6" => 17,
        "F7" => 18,
        "F8" => 19,
        "F9" => 20,
        "F10" => 21,
        "F11" => 23,
        "F12" => 24,
        _ => 0,
    };
    if n != 0 {
        if m > 1 {
            write!(out, "\x1b[{n};{m}~").unwrap();
        } else {
            write!(out, "\x1b[{n}~").unwrap();
        }
        return;
    }
    let f = match i.key {
        "F1" => Some('P'),
        "F2" => Some('Q'),
        "F3" => Some('R'),
        "F4" => Some('S'),
        _ => None,
    };
    if let Some(c) = f {
        if m > 1 {
            write!(out, "\x1b[1;{m}{c}").unwrap();
        } else {
            write!(out, "\x1bO{c}").unwrap();
        }
        return;
    }
    let other = |out: &mut String, c: char| {
        write!(out, "\x1b[27;{m};{}~", c as u32).unwrap();
    };
    let c = match i.key {
        "Enter" => {
            if i.ctrl || i.shift {
                other(out, '\r');
                return;
            }
            '\r'
        }
        "Backspace" => {
            if i.ctrl || i.shift {
                other(out, '\x7f');
                return;
            }
            '\x7f'
        }
        "Tab" => {
            if i.ctrl {
                other(out, '\t');
                return;
            }
            if i.alt {
                out.push('\x1b');
            }
            out.push_str(if i.shift { "\x1b[Z" } else { "\t" });
            return;
        }
        "Escape" => '\x1b',
        s => {
            let mut chars = s.chars();
            let Some(mut c) = chars.next() else {
                return;
            };
            if chars.next().is_some() {
                return;
            }
            if i.shift {
                c = shifted(c);
            }
            if i.ctrl {
                c = match c {
                    'a'..='z' => char::from(c as u8 - b'a' + 1),
                    ' ' | '@' | '2' => '\0',
                    '[' => '\x1b',
                    '\\' => '\x1c',
                    ']' => '\x1d',
                    '^' | '6' => '\x1e',
                    '/' | '_' => '\x1f',
                    _ => {
                        other(out, c);
                        return;
                    }
                };
            }
            c
        }
    };
    if i.alt {
        out.push('\x1b');
    }
    out.push(c);
}
fn shifted(c: char) -> char {
    if c.is_ascii_lowercase() {
        return c.to_ascii_uppercase();
    }
    "1234567890-=[]\\;',./`"
        .chars()
        .position(|x| x == c)
        .and_then(|n| "!@#$%^&*()_+{}|:\"<>?~".chars().nth(n))
        .unwrap_or(c)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encoding() {
        let mut s = String::new();
        for (key, app, expected) in [
            ("Up", false, "\x1b[A"),
            ("Up", true, "\x1bOA"),
            ("F12", false, "\x1b[24~"),
            ("Enter", false, "\r"),
        ] {
            encode_key(
                &Input {
                    key,
                    ..Default::default()
                },
                app,
                &mut s,
            );
            assert_eq!(s, expected);
        }
        encode_key(
            &Input {
                key: "c",
                ctrl: true,
                ..Default::default()
            },
            false,
            &mut s,
        );
        assert_eq!(s, "\x03");
    }
}
