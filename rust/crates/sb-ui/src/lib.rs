//! sb-ui: Rust port of Switchboard's caution-based desktop/web UI.
//! Read `crates/sb-ui/UI-ARCH.md` before editing or adding view modules.
//! See `SB-PLAN.md` at the repo root for module ownership.

// ---- ui-shell (foundation: View, look, icons, measure, shell chrome, markdown, ui slots, tour)
pub mod focus_head;
pub mod header;
pub mod icons;
pub mod look;
pub mod markdown;
pub mod measure;
pub mod menubar;
pub mod rail;
pub mod toast;
pub mod tour;
pub mod ui_render;
pub mod ui_slots;
pub mod view;

// ---- ui-focus (focus view, composer, mentions, attachments, terminal, browser, subviews, widgets)
pub mod attach_view;
pub mod browser_pane;
pub mod focus;
pub mod mention;
pub mod subview;
pub mod talk_view;
pub mod term_pane;
pub mod widget_view;

// ---- ui-wall (wall layout, tiles, new-session bar, operators wall, idle animations)
pub mod idle;
pub mod idle_walker;
pub mod newbar;
pub mod operator_wall;
pub mod tile;
pub mod wall;

// ---- ui-settings (settings, hosts, operators, scripts views)
pub mod hosts_editors;
pub mod hosts_view;
pub mod operators_view;
pub mod script_view;
pub mod settings_view;

// ---- ui-panels (diff, changes, notes, note cards, image widget, file picker)
pub mod changes_view;
pub mod diffview;
pub mod filepick;
pub mod image_widget;
pub mod note_card;
pub mod notes_view;

pub use view::{mount_view, View, ViewBridge, ViewRef};
