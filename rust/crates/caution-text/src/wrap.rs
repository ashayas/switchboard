//! Greedy word wrap with incremental rewrap (port of terminal/text/wrap.go).
//!
//! Lines are byte ranges into the source string. Breaks prefer spaces;
//! trailing spaces hang past the line end; `\n` always breaks.

/// A wrapped line: byte range `[start, end)` into the source string.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Line {
    pub start: usize,
    pub end: usize,
}

impl Line {
    pub const fn new(start: usize, end: usize) -> Line {
        Line { start, end }
    }
}

const UTF_MAX: usize = 4;

/// Wraps `s` to `max_w` using `measure(substring)`.
pub fn wrap(mut measure: impl FnMut(&str) -> f32, s: &str, max_w: f32) -> Vec<Line> {
    wrap_ranges(|a, b| measure(&s[a..b]), s, max_w)
}

/// Wraps `s` to `max_w` using `measure(start, end)` over byte ranges.
pub fn wrap_ranges(measure: impl FnMut(usize, usize) -> f32, s: &str, max_w: f32) -> Vec<Line> {
    let mut w = Wrapper::new(measure, s, max_w);
    w.seek(0);
    let mut out = Vec::new();
    while !w.done {
        out.push(w.step().0);
    }
    out
}

/// Caches the last wrap and rewraps only from the first edited line
/// (Go `text.WrapCache`).
#[derive(Clone, Debug, Default)]
pub struct WrapCache {
    s: String,
    max_w: f32,
    lines: Option<Vec<Line>>,
    reach: Vec<usize>,
}

impl WrapCache {
    pub fn new() -> WrapCache {
        WrapCache::default()
    }

    pub fn wrap(&mut self, mut measure: impl FnMut(&str) -> f32, s: &str, max_w: f32) -> &[Line] {
        if self.lines.is_some() && self.s == s && self.max_w == max_w {
            return self.lines.as_deref().unwrap();
        }
        let old = std::mem::take(&mut self.s);
        let (old_lines, old_reach): (Vec<Line>, Vec<usize>) = if self.max_w != max_w {
            (Vec::new(), Vec::new())
        } else {
            (self.lines.take().unwrap_or_default(), std::mem::take(&mut self.reach))
        };
        let (ob, sb) = (old.as_bytes(), s.as_bytes());
        let mut p = 0;
        while p < ob.len() && p < sb.len() && ob[p] == sb[p] {
            p += 1;
        }
        let mut q = 0;
        while q < ob.len() - p && q < sb.len() - p && ob[ob.len() - 1 - q] == sb[sb.len() - 1 - q] {
            q += 1;
        }
        // lines that never read past the first changed byte are still valid
        let mut j = 0;
        while j < old_lines.len() && old_reach[j] <= p {
            j += 1;
        }
        let mut lines: Vec<Line> = old_lines[..j].to_vec();
        let mut reach: Vec<usize> = old_reach[..j].to_vec();
        let mut w = Wrapper::new(|a, b| measure(&s[a..b]), s, max_w);
        if j > 0 {
            w.seek(old_lines[j].start);
        } else {
            w.seek(0);
        }
        let delta = s.len() as isize - old.len() as isize;
        let sh = |v: usize| (v as isize + delta) as usize;
        let mut k = j;
        while !w.done {
            let pos = w.pos();
            if pos >= s.len() - q {
                let back = pos as isize - delta;
                while k < old_lines.len() && (old_lines[k].start as isize) < back {
                    k += 1;
                }
                if k < old_lines.len() && old_lines[k].start as isize == back {
                    for i in k..old_lines.len() {
                        lines.push(Line { start: sh(old_lines[i].start), end: sh(old_lines[i].end) });
                        reach.push(sh(old_reach[i]));
                    }
                    break;
                }
            }
            let (ln, r) = w.step();
            lines.push(ln);
            reach.push(r);
        }
        self.s.clear();
        self.s.push_str(s);
        self.max_w = max_w;
        self.reach = reach;
        self.lines = Some(lines);
        self.lines.as_deref().unwrap()
    }
}

struct Wrapper<'a, M> {
    measure: M,
    s: &'a str,
    max_w: f32,
    bounds: Vec<usize>,
    n: usize,
    i: usize,
    end: usize,
    reach: usize,
    done: bool,
}

impl<'a, M: FnMut(usize, usize) -> f32> Wrapper<'a, M> {
    fn new(measure: M, s: &'a str, max_w: f32) -> Self {
        Wrapper { measure, s, max_w, bounds: Vec::new(), n: 0, i: 0, end: 0, reach: 0, done: false }
    }

    fn seek(&mut self, pos: usize) {
        self.end = match self.s.as_bytes()[pos..].iter().position(|&b| b == b'\n') {
            Some(nl) => pos + nl,
            None => self.s.len(),
        };
        self.bounds.clear();
        for (i, _) in self.s[pos..self.end].char_indices() {
            self.bounds.push(pos + i);
        }
        self.bounds.push(self.end);
        self.n = self.bounds.len() - 1;
        self.i = 0;
    }

    fn pos(&self) -> usize {
        self.bounds[self.i]
    }

    // decoding a rune peeks up to UTFMax bytes past the bound
    fn at(&mut self, x: usize) -> usize {
        let b = self.bounds[x];
        let mut r = b + UTF_MAX;
        if x == self.n || r > self.end {
            r = self.end + 1;
        }
        self.reach = self.reach.max(r);
        b
    }

    fn meas(&mut self, a: usize, b: usize) -> f32 {
        let (a, b) = (self.at(a), self.at(b));
        (self.measure)(a, b)
    }

    fn step(&mut self) -> (Line, usize) {
        self.reach = 0;
        let s = self.s.as_bytes();
        let n = self.n;
        let mut i = self.i;
        let ln;
        if n == 0 {
            ln = Line { start: self.bounds[0], end: self.bounds[0] };
        } else {
            let (mut lo, mut hi) = (i + 1, n);
            let mut step = 1;
            while lo < hi {
                let k = (lo + step).min(hi);
                if self.meas(i, k) > self.max_w {
                    hi = k - 1;
                    break;
                }
                lo = k;
                step *= 2;
            }
            while lo < hi {
                let mid = (lo + hi + 1) >> 1;
                if self.meas(i, mid) <= self.max_w {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            let mut brk = lo;
            if brk < n {
                let mut sp = None;
                let mut j = brk;
                while j > i {
                    let aj = self.at(j);
                    if s[aj - 1] == b' ' || s[aj] == b' ' {
                        sp = Some(j);
                        break;
                    }
                    j -= 1;
                }
                if let Some(sp) = sp {
                    if sp > i {
                        brk = sp;
                    }
                }
            }
            let mut line_end = brk;
            while brk < n && line_end > i && s[self.at(line_end) - 1] == b' ' {
                line_end -= 1;
            }
            let mut le = self.at(line_end);
            if line_end == i {
                le = self.at(brk);
            }
            ln = Line { start: self.at(i), end: le };
            i = brk;
            while i < n && s[self.at(i)] == b' ' {
                i += 1;
            }
        }
        if i < n {
            self.i = i;
            return (ln, self.reach);
        }
        let r = self.end + 1;
        if self.end >= s.len() {
            self.done = true;
        } else {
            self.seek(self.end + 1);
        }
        (ln, r)
    }
}
