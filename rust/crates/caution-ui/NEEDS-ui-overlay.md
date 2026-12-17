# ui-overlay → ui-core requests

Owner of `dialog.rs`, `glass.rs`, `contextmenu.rs`, `menubar.rs`, `tableview.rs`, `termgrid.rs`, `termglyph.rs`.
(`extras.rs` is owned by `caution-ui-extra`.)

## Resolved
- [x] `Cargo.toml`: `unicode-segmentation = "1"` and `unicode-width = "0.2"` added.
- [x] `lib.rs`: all ui-overlay modules declared (`contextmenu`, `dialog`, `glass`, `menubar`, `tableview`, `termglyph`, `termgrid`).
- [x] Core/UI hooks: arena, `Widget` trait capabilities (`is_dialog`, `dialog_dismiss`, `glass`, `menubar_reset`, `menu_combo`, `menu_perform`, `activate_row`, `raw_keys`, `on_button`, `blink_tick`, scrolling), `Ui` helpers, `paint_focus_ring`, `paint_check`.
- [x] `contextmenu_hook.rs`: wired to `crate::contextmenu::{context_click, open_pop_menu}` (2-line forwarding update).

## Optional / Open
- [ ] `lib.rs` top-level `pub use` re-exports (optional convenience if downstream crates expect `caution_ui::Dialog` etc. instead of `caution_ui::dialog::Dialog`):
  `Dialog`, `Glass`, `ContextMenu`, `MenuSpec`, `MenuItemSpec`, `MenuBar`, `canonical_menu_combo`, `combo_label`, `TableView`, `TableColumn`, `CellKind`, `RowMeta`, `TermGrid`, `TermRun`, `TermCursor`.
