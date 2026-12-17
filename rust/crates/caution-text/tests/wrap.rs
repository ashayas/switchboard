use caution_text::*;

fn meas(s: &str) -> f32 { s.chars().count() as f32 * 7.0 }
fn l(a: usize, b: usize) -> Line { Line::new(a, b) }

#[test]
fn wrap_fits() {
    assert_eq!(wrap(meas, "ab cd", 100.0), vec![l(0, 5)]);
}

#[test]
fn wrap_trailing_spaces() {
    assert_eq!(wrap(meas, "ab \ncd  ", 100.0), vec![l(0, 3), l(4, 8)]);
}

#[test]
fn wrap_word_break() {
    assert_eq!(wrap(meas, "aaaa aaaa aaaa aaaa", 100.0), vec![l(0, 14), l(15, 19)]);
}

#[test]
fn wrap_break_spaces() {
    assert_eq!(wrap(meas, "aa   bb", 30.0), vec![l(0, 2), l(5, 7)]);
}

#[test]
fn wrap_long_word() {
    assert_eq!(wrap(meas, "aaaaaaaaaaaaaaa", 70.0), vec![l(0, 10), l(10, 15)]);
}

#[test]
fn wrap_newlines() {
    assert_eq!(wrap(meas, "ab\n\ncd", 100.0), vec![l(0, 2), l(3, 3), l(4, 6)]);
}

#[test]
fn wrap_trailing_newline() {
    assert_eq!(wrap(meas, "ab\n", 100.0), vec![l(0, 2), l(3, 3)]);
}

#[test]
fn wrap_empty() {
    assert_eq!(wrap(meas, "", 100.0), vec![l(0, 0)]);
}

#[test]
fn wrap_multibyte() {
    assert_eq!(wrap(meas, "éé éé", 30.0), vec![l(0, 4), l(5, 9)]);
}

#[test]
fn wrap_advances() {
    assert_eq!(wrap(meas, "abc", 1.0), vec![l(0, 1), l(1, 2), l(2, 3)]);
}

#[test]
fn wrap_cost() {
    let s = "lorem ipsum dolor sit amet ".repeat(4000);
    let mut measured = 0usize;
    let lines = wrap_ranges(|a, b| { measured += b - a; (b - a) as f32 * 7.0 }, &s, 560.0);
    assert!(lines.len() >= s.len() / 100, "got {} lines for {} bytes", lines.len(), s.len());
    assert!(measured <= 64 * s.len(), "measured {measured} bytes to wrap {}", s.len());
}

/// PCG-ish deterministic RNG (Go uses math/rand/v2 PCG; the sequence differs,
/// which is fine: the property under test is cache == full wrap).
struct Rng(u64);
impl Rng {
    fn n(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) % n as u64) as usize
    }
}

#[test]
fn rewrap() {
    let bumpy = |s: &str| {
        let mut h: i64 = 0;
        for r in s.chars() {
            h = h.wrapping_mul(31).wrapping_add(r as i64);
        }
        s.chars().count() as f32 * 7.0 + (h & 7) as f32
    };
    let mut rng = Rng(12);
    let pieces = ["a", "bb", " ", "  ", "\n", "\n\n", "é", "word ", "lorem ipsum dolor ", "x"];
    for max_w in [1.0f32, 30.0, 70.0, 140.0] {
        let mut c = WrapCache::new();
        let mut s = String::new();
        for _ in 0..3000 {
            let mut at = rng.n(s.len() + 1);
            while at < s.len() && !s.is_char_boundary(at) {
                at += 1;
            }
            if !s.is_empty() && rng.n(3) == 0 {
                let mut end = s.len().min(at + rng.n(12));
                while end < s.len() && !s.is_char_boundary(end) {
                    end += 1;
                }
                s.replace_range(at..end, "");
            } else {
                s.insert_str(at, pieces[rng.n(pieces.len())]);
            }
            let got = c.wrap(bumpy, &s, max_w).to_vec();
            assert_eq!(got, wrap(bumpy, &s, max_w), "maxW {max_w} {s:?}");
        }
    }
}

#[test]
fn rewrap_cost() {
    use std::cell::Cell;
    let measured = Cell::new(0usize);
    let m = |s: &str| { measured.set(measured.get() + s.len()); s.len() as f32 * 7.0 };
    let para = "lorem ipsum dolor sit amet ".repeat(40);
    let mut s = format!("{para}\n").repeat(50);
    let mut c = WrapCache::new();
    c.wrap(m, &s, 560.0);
    let full = measured.get();
    let mid = s.len() / 2;
    for i in 0..20 {
        measured.set(0);
        s.insert(mid + i, 'x');
        c.wrap(m, &s, 560.0);
        assert!(measured.get() * 25 <= full, "keystroke measured {}, full wrap {full}", measured.get());
    }
}
