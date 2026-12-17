//! Seam between ui.rs (core) and contextmenu.rs (ui-overlay). Core calls these;
//! they forward to `crate::contextmenu::{context_click, open_pop_menu}`
//! (see CONTRACT.md §Overlay hooks).

use crate::ui::Ui;
use crate::widget::WidgetId;

/// Go `UI.contextClick` (right click / ctrl-click).
pub(crate) fn context_click(ui: &mut Ui, x: f32, y: f32) {
    crate::contextmenu::context_click(ui, x, y);
}

/// Go `UI.openPopMenu` (pointer-down on a node with PopMenuItems).
pub(crate) fn open_pop_menu(ui: &mut Ui, owner: WidgetId) {
    crate::contextmenu::open_pop_menu(ui, owner);
}
