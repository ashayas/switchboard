//! Client-side widget toolkit: layout, widgets, interaction (port of caution/terminal/ui).
//!
//! Read `CONTRACT.md` (crate root) before adding widgets: arena + `Widget`
//! trait + `Ui` dispatch conventions.

// ---- core (ui-core) ----
pub mod bench;
pub mod containers;
pub mod contextmenu_hook;
pub mod metrics;
pub mod run;
pub mod semantics;
pub mod theme;
pub mod tree;
pub mod ui;
pub mod widget;
#[cfg(any(test, feature = "testing"))]
pub mod testutil;
#[cfg(test)]
mod core_tests;

// ---- ui-extra (wire+gfx worker) ----
pub mod grid;
pub mod icons;
pub mod splitview;
pub mod veil;

// ---- ui-text ----
pub mod controls;
pub mod richtext;
pub mod textarea;
pub mod textfield;
pub mod widgets;

// ---- ui-overlay ----
pub mod contextmenu;
pub mod dialog;
pub mod extras;
pub mod glass;
pub mod menubar;
pub mod tableview;
pub mod termglyph;
pub mod termgrid;

pub use metrics::{metrics, MetricSet};
pub use run::{Placed, Run};
pub use semantics::{Role, Semantic, SemanticNode, SemanticRow};
pub use theme::T;
pub use ui::{combo_string, menubar_h, MeasureFn, Motion, TextSelection, TextState, Ui};
pub use widget::{
    contains, paint_focus_ring, Anchors, Callback, ContextItem, Core, DockSide, Effect, GlassInput, IdCallback, Key,
    Plain, SelectionCallback, Size, SizeKind, StackSize, TextInput, Widget, WidgetId,
};
