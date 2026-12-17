//! cterm terminal core and caution SDK adapter.
//! Coordinates use (column, row), except `vt100::Screen`.
pub mod emulator;
pub mod grid;
pub mod keys;
pub mod looks;
pub mod mouse;
pub mod pty;
#[cfg(feature = "sdk")]
pub mod sdk;
pub mod selection;
pub mod settings;
pub mod view;
pub mod window;

pub use emulator::Emulator;
pub use looks::{look_index, Look, EFFECTS};
pub use pty::{Options, Term};
#[cfg(feature = "sdk")]
pub use sdk::{prepare_bundle, view_menu, Tab, Window, WindowOptions};
pub use settings::{load_fonts, Settings};
#[cfg(not(feature = "sdk"))]
pub use window::{Window, WindowOptions};

pub const DEFAULT_FONT_SIZE: f64 = 14.0;
pub const DEFAULT_FONTS: &str = "~/Library/Fonts/FiraCodeNerdFontMono-{Regular,Bold}.ttf";

pub fn clamp_font_size(size: f64) -> f64 {
    size.clamp(8.0, 40.0)
}

pub const LOOKS: [&str; 11] = [
    "None",
    "CRT",
    "Green Phosphor",
    "Amber Phosphor",
    "Bloom",
    "Chromatic",
    "Vaporwave",
    "Underwater",
    "Matrix Rain",
    "Thermal",
    "Glitch",
];
