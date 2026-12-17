//! Key names the browser pane and tools can send (browser.go namedKeys / keyFor).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CdpKey {
    pub key: &'static str,
    pub code: &'static str,
    pub text: &'static str,
    pub vk: i64,
}

pub const MOD_ALT: i64 = 1;
pub const MOD_CTRL: i64 = 2;
pub const MOD_META: i64 = 4;
pub const MOD_SHIFT: i64 = 8;

pub const KEY_ENTER: CdpKey = CdpKey { key: "Enter", code: "Enter", text: "\r", vk: 13 };

const fn k(key: &'static str, vk: i64) -> CdpKey {
    CdpKey { key, code: key, text: "", vk }
}

const NAMED: &[(&str, CdpKey)] = &[
    ("Enter", KEY_ENTER),
    ("Tab", k("Tab", 9)),
    ("Escape", k("Escape", 27)),
    ("Backspace", k("Backspace", 8)),
    ("Delete", k("Delete", 46)),
    ("Left", k("ArrowLeft", 37)),
    ("Up", k("ArrowUp", 38)),
    ("Right", k("ArrowRight", 39)),
    ("Down", k("ArrowDown", 40)),
    ("Home", k("Home", 36)),
    ("End", k("End", 35)),
    ("PageUp", k("PageUp", 33)),
    ("PageDown", k("PageDown", 34)),
    ("Insert", k("Insert", 45)),
];

const LETTERS: [&str; 26] = [
    "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s", "t", "u", "v", "w", "x", "y", "z",
];
const LETTER_CODES: [&str; 26] = [
    "KeyA", "KeyB", "KeyC", "KeyD", "KeyE", "KeyF", "KeyG", "KeyH", "KeyI", "KeyJ", "KeyK", "KeyL", "KeyM", "KeyN", "KeyO", "KeyP",
    "KeyQ", "KeyR", "KeyS", "KeyT", "KeyU", "KeyV", "KeyW", "KeyX", "KeyY", "KeyZ",
];
const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
const DIGIT_CODES: [&str; 10] = ["Digit0", "Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7", "Digit8", "Digit9"];

pub fn key_for(name: &str) -> Option<CdpKey> {
    if let Some((_, k)) = NAMED.iter().find(|(n, _)| *n == name) {
        return Some(*k);
    }
    let b = name.as_bytes();
    if b.len() == 1 {
        let c = b[0];
        if c.is_ascii_lowercase() {
            let i = (c - b'a') as usize;
            return Some(CdpKey { key: LETTERS[i], code: LETTER_CODES[i], text: "", vk: (c - b'a' + b'A') as i64 });
        }
        if c.is_ascii_digit() {
            let i = (c - b'0') as usize;
            return Some(CdpKey { key: DIGITS[i], code: DIGIT_CODES[i], text: "", vk: c as i64 });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keys() {
        assert_eq!(key_for("Left").unwrap().key, "ArrowLeft");
        let a = key_for("a").unwrap();
        assert_eq!((a.key, a.code, a.vk), ("a", "KeyA", 65));
        let d = key_for("7").unwrap();
        assert_eq!((d.code, d.vk), ("Digit7", 55));
        assert!(key_for("A").is_none() && key_for("F1").is_none());
    }
}
