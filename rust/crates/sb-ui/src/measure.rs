//! Port of measure.go plus shared text/widget measurement & small chrome helpers
//! (`drawn_w`, `icon_w`, `text_w`, `kbd_w`, `kbd`, `icon`, `chip`, `ink_chip`,
//! `code_chip`, `icon_button`, `expand_tabs`, `trim_lines`, `wrap_lines`).

use std::sync::{Arc, OnceLock};

use caution::gfx::{Font, FontOpts};
use caution::text::{parse_font, Registry, Shaper};
use caution::{glass, label, panel, px, Node, A};
use parking_lot::Mutex;

use crate::icons::{ICON_FONT, INTER_FONT, MONO_FONT};
use crate::view::fill;

static SHAPER: OnceLock<Mutex<Shaper>> = OnceLock::new();

fn shaper() -> &'static Mutex<Shaper> {
    SHAPER.get_or_init(|| {
        let reg = Registry::new();
        for (family, bytes) in [
            ("Inter", INTER_FONT),
            ("JetBrains Mono", MONO_FONT),
            ("Lucide", ICON_FONT),
        ] {
            if let Ok(ff) = parse_font(bytes) {
                reg.add(family, ff);
            }
        }
        reg.set_defaults("Inter", "JetBrains Mono", &[] as &[&str]);
        Mutex::new(Shaper::new(reg))
    })
}

/// Port of Go `drawnW` (measure.go): measures `s` with the embedded Inter / JetBrains Mono / Lucide
/// shaper at DPR 2.
pub fn drawn_w(s: &str, size: f64, opts: FontOpts) -> f64 {
    let mut sh = shaper().lock();
    let font = Font::new(size as f32, opts);
    sh.shape(&font, 2.0, s).width as f64
}

/// Port of Go `iconW` (measure.go).
pub fn icon_w(glyph: &str, size: f64) -> f64 {
    drawn_w(
        glyph,
        size,
        FontOpts {
            family: Arc::from("Lucide"),
            ..Default::default()
        },
    )
}

/// Port of Go `expandTabs` (agent.go): expands tabs to 8-column stops.
pub fn expand_tabs(ln: &str) -> String {
    if !ln.contains('\t') {
        return ln.to_string();
    }
    let mut b = String::with_capacity(ln.len());
    let mut col = 0usize;
    for r in ln.chars() {
        if r == '\t' {
            let n = 8 - (col % 8);
            for _ in 0..n {
                b.push(' ');
            }
            col += n;
            continue;
        }
        b.push(r);
        col += 1;
    }
    b
}

/// Port of Go `trimLines` (agent.go).
pub fn trim_lines(s: &str, lines: usize, chars: usize) -> String {
    let trimmed = s.trim_end_matches(['\n', ' ']);
    let mut ls: Vec<String> = trimmed.split('\n').map(expand_tabs).collect();
    let mut cut = false;
    if ls.len() > lines {
        ls.truncate(lines);
        cut = true;
    }
    let mut out = ls.join("\n");
    let runes: Vec<char> = out.chars().collect();
    if runes.len() > chars {
        out = runes[..chars].iter().collect();
        cut = true;
    }
    if cut {
        out.push_str("\n…");
    }
    out
}

/// Port of Go `textW` (tile.go): fast rune-count estimate used for layout widths.
pub fn text_w(s: &str, size: f64, mono: bool) -> f64 {
    let per = if mono { size * 0.62 } else { size * 0.56 };
    expand_tabs(s).chars().count() as f64 * per
}

/// Port of Go `wrapLines` (focus.go): word-wraps paragraphs at `text_w(...) * 1.05 > width`.
pub fn wrap_lines(s: &str, size: f64, width: f64) -> Vec<String> {
    let mut lines = Vec::new();
    for para in s.split('\n') {
        let mut line = String::new();
        for w in para.split_whitespace() {
            let next = if line.is_empty() {
                w.to_string()
            } else {
                format!("{line} {w}")
            };
            if !line.is_empty() && text_w(&next, size, false) * 1.05 > width {
                lines.push(line);
                line = w.to_string();
                continue;
            }
            line = next;
        }
        lines.push(line);
    }
    lines
}

/// Port of Go `icon` (tile.go): Lucide icon label.
pub fn icon(glyph: &str, size: f64, color: &str) -> Node {
    label(glyph).font("Lucide").font_size(size).color(color)
}

/// Port of Go `kbdW` (tile.go).
pub fn kbd_w(keys: &str) -> f64 {
    text_w(keys, 10.0, true) + 10.0
}

/// Port of Go `kbd` (tile.go): keyboard shortcut badge.
pub fn kbd(keys: &str) -> Node {
    panel()
        .w(kbd_w(keys))
        .h(18.0)
        .bg("$panelAlt")
        .border("$edge", 1.0)
        .radius(4.0)
        .kids([label(keys)
            .font_size(10.0)
            .mono()
            .color("$inkDim")
            .anchor(A {
                center_x: px(0.0),
                center_y: px(0.0),
                ..A::default()
            })])
}

/// Port of Go `chip` (tile.go).
pub fn chip(text: &str, glyph: &str) -> Node {
    ink_chip(text, glyph, "$inkFaint")
}

/// Port of Go `inkChip` (tile.go).
pub fn ink_chip(text: &str, glyph: &str, ink: &str) -> Node {
    panel()
        .w(text_w(text, 11.0, false) + 30.0)
        .h(20.0)
        .bg("$panelAlt")
        .radius(5.0)
        .kids([
            icon(glyph, 11.0, ink).anchor(A {
                left: px(7.0),
                center_y: px(0.0),
                ..A::default()
            }),
            label(text)
                .font_size(11.0)
                .weight(550)
                .color("$inkDim")
                .anchor(A {
                    left: px(22.0),
                    center_y: px(0.0),
                    ..A::default()
                }),
        ])
}

/// Port of Go `codeChip` (tile.go).
pub fn code_chip(text: &str, size: f64) -> Node {
    panel()
        .w(text_w(text, size, true) + 14.0)
        .h(size + 12.0)
        .bg("$codeBg")
        .radius(5.0)
        .kids([label(text)
            .font_size(size)
            .mono()
            .color("$ink")
            .anchor(A {
                left: px(7.0),
                center_y: px(0.0),
                ..A::default()
            })])
}

/// Port of Go `iconButton` (tile.go).
pub fn icon_button(glyph: &str, tip: &str, f: impl Fn() + 'static) -> Node {
    panel()
        .w(28.0)
        .h(28.0)
        .radius(7.0)
        .bg("$panelAlt")
        .border("$edgeSoft", 1.0)
        .kids([
            icon(glyph, 14.0, "$inkDim").anchor(A {
                center_x: px(0.0),
                center_y: px(0.0),
                ..A::default()
            }),
            glass()
                .anchor(fill())
                .tip(tip)
                .on_pick(move |_, _, _| f()),
        ])
}
