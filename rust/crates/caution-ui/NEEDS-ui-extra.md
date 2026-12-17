# UI extra integration requirements

Contract b1ce199 is consumed. grid.rs, splitview.rs, veil.rs and icons.rs are ported with tests.

1. ~~containers.rs `Axis`/`Align`~~ — done on master, consumed.
2. ~~`Widget::min_content_width` / `Ui::min_content_width`~~ — DONE: added to `Widget` trait (`widget.rs`)
   and `Ui::min_content_width(id)` dispatch (`ui.rs`), implemented inside `impl Widget` for both `Label`
   (`widgets.rs`) and `RichText` (`richtext.rs`), and wired into `grid.rs` (`cx.min_content_width(id)`)
   with a wrapping `RichText` grid column test (`grid::tests::wrapped_richtext_shrinks_to_widest_word`).

Veil uses the existing `Ui::input` / `Ui::attached` and exports the free `veil::dismiss` hook. No other core changes needed.
