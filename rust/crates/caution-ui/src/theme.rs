//! Port of terminal/ui/theme.go. Go keeps a global `map[string]*gfx.Color`;
//! here the theme is thread-local (the UI is single-threaded, and parallel
//! tests stay isolated). The 13 built-in tokens live in a fixed array indexed
//! by [`T`] so paint code never hashes; custom tokens go in a side map.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use caution_gfx::{self as gfx, Color};

/// Built-in theme tokens (same names and defaults as Go).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum T {
    Bg,
    Accent,
    Ink,
    InkDim,
    InkFaint,
    Panel,
    PanelAlt,
    PanelInset,
    Edge,
    EdgeSoft,
    Titlebar,
    Control,
    ControlEdge,
}

pub const BUILTIN: [(T, &str, &str); 13] = [
    (T::Bg, "bg", "#16181d"),
    (T::Accent, "accent", "#4f8cff"),
    (T::Ink, "ink", "#e8eaf0"),
    (T::InkDim, "inkDim", "#9aa3b2"),
    (T::InkFaint, "inkFaint", "#6b7280"),
    (T::Panel, "panel", "#262b33"),
    (T::PanelAlt, "panelAlt", "#20252c"),
    (T::PanelInset, "panelInset", "#1b1f26"),
    (T::Edge, "edge", "#3a4150"),
    (T::EdgeSoft, "edgeSoft", "#333a46"),
    (T::Titlebar, "titlebar", "#2e343e"),
    (T::Control, "control", "#2e343e"),
    (T::ControlEdge, "controlEdge", "#4a5262"),
];

impl T {
    pub fn name(self) -> &'static str {
        BUILTIN[self as usize].1
    }
    pub fn from_name(name: &str) -> Option<T> {
        BUILTIN.iter().find(|b| b.1 == name).map(|b| b.0)
    }
}

/// A theme token reference: built-in (fast) or custom by name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TokenRef {
    Builtin(T),
    Custom(String),
}

impl TokenRef {
    pub fn parse(name: &str) -> TokenRef {
        match T::from_name(name) {
            Some(t) => TokenRef::Builtin(t),
            None => TokenRef::Custom(name.to_string()),
        }
    }
    pub fn get(&self) -> Option<Color> {
        match self {
            TokenRef::Builtin(t) => Some(color(*t)),
            TokenRef::Custom(n) => tok(n),
        }
    }
}

#[derive(Clone)]
pub struct Theme {
    pub builtin: [Color; 13],
    pub custom: HashMap<String, Color>,
}

impl Default for Theme {
    fn default() -> Self {
        let mut builtin = [Color::default(); 13];
        for (t, _, hex) in BUILTIN {
            builtin[t as usize] = gfx::hex(hex);
        }
        Theme { builtin, custom: HashMap::new() }
    }
}

impl Theme {
    pub fn get(&self, name: &str) -> Option<Color> {
        match T::from_name(name) {
            Some(t) => Some(self.builtin[t as usize]),
            None => self.custom.get(name).copied(),
        }
    }
    /// Returns the slot for an existing token (Go `Theme[k]` non-nil).
    pub fn slot(&mut self, name: &str) -> Option<&mut Color> {
        match T::from_name(name) {
            Some(t) => Some(&mut self.builtin[t as usize]),
            None => self.custom.get_mut(name),
        }
    }
    pub fn set(&mut self, name: &str, c: Color) {
        match self.slot(name) {
            Some(s) => *s = c,
            None => {
                self.custom.insert(name.to_string(), c);
            }
        }
    }
}

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    gfx::rgba(r as f32 / 255., g as f32 / 255., b as f32 / 255., 1.)
}

const DEFAULT_BUILTIN: [Color; 13] = [
    rgb(0x16, 0x18, 0x1d), // Bg
    rgb(0x4f, 0x8c, 0xff), // Accent
    rgb(0xe8, 0xea, 0xf0), // Ink
    rgb(0x9a, 0xa3, 0xb2), // InkDim
    rgb(0x6b, 0x72, 0x80), // InkFaint
    rgb(0x26, 0x2b, 0x33), // Panel
    rgb(0x20, 0x25, 0x2c), // PanelAlt
    rgb(0x1b, 0x1f, 0x26), // PanelInset
    rgb(0x3a, 0x41, 0x50), // Edge
    rgb(0x33, 0x3a, 0x46), // EdgeSoft
    rgb(0x2e, 0x34, 0x3e), // Titlebar
    rgb(0x2e, 0x34, 0x3e), // Control
    rgb(0x4a, 0x52, 0x62), // ControlEdge
];

thread_local! {
    static THEME: RefCell<Theme> = RefCell::new(Theme::default());
    static BUILTIN_CACHE: [Cell<Color>; 13] = const { [
        Cell::new(DEFAULT_BUILTIN[0]),
        Cell::new(DEFAULT_BUILTIN[1]),
        Cell::new(DEFAULT_BUILTIN[2]),
        Cell::new(DEFAULT_BUILTIN[3]),
        Cell::new(DEFAULT_BUILTIN[4]),
        Cell::new(DEFAULT_BUILTIN[5]),
        Cell::new(DEFAULT_BUILTIN[6]),
        Cell::new(DEFAULT_BUILTIN[7]),
        Cell::new(DEFAULT_BUILTIN[8]),
        Cell::new(DEFAULT_BUILTIN[9]),
        Cell::new(DEFAULT_BUILTIN[10]),
        Cell::new(DEFAULT_BUILTIN[11]),
        Cell::new(DEFAULT_BUILTIN[12]),
    ] };
}

/// Fast built-in token lookup (Go `*Theme["ink"]`).
#[inline]
pub fn color(t: T) -> Color {
    BUILTIN_CACHE.with(|b| b[t as usize].get())
}

/// Lookup by name (Go `Tok(name)`); None for an unknown token.
pub fn tok(name: &str) -> Option<Color> {
    THEME.with(|th| th.borrow().get(name))
}

pub fn with_theme<R>(f: impl FnOnce(&mut Theme) -> R) -> R {
    THEME.with(|th| {
        let mut th = th.borrow_mut();
        let r = f(&mut th);
        BUILTIN_CACHE.with(|cache| {
            for (dst, &src) in cache.iter().zip(th.builtin.iter()) {
                dst.set(src);
            }
        });
        r
    })
}

/// Restore the defaults (tests).
pub fn reset_theme() {
    with_theme(|t| *t = Theme::default());
}

pub(crate) fn theme_color(hex: &str) -> Color {
    if !gfx::valid_hex(hex) {
        crate::ui::warn_once("malformed hex color", hex);
    }
    gfx::hex(hex)
}

/// Go `ApplyTheme`.
pub fn apply_theme<'a>(tokens: impl IntoIterator<Item = (&'a str, &'a str)>) {
    with_theme(|th| {
        for (k, v) in tokens {
            th.set(k, theme_color(v));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_builtin_cache_matches_theme_default() {
        let def = Theme::default();
        assert_eq!(DEFAULT_BUILTIN, def.builtin);
    }
}
