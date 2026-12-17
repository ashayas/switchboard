# ui-text → ui-core requests (open items)

ui-text owns textfield.rs, textarea.rs, richtext.rs, widgets.rs (Panel, Label, Button, Checkbox,
paint_check, ColorRef), controls.rs (Progress, Slider, RadioGroup, Tabs). All build against CONTRACT.md.

## 1. ~~`Widget::min_content_width` (needed by grid.rs)~~ — DONE
`Widget::min_content_width` (`widget.rs`) and `Ui::min_content_width` (`ui.rs`) are in place; both
`Label` (`widgets.rs`) and `RichText` (`richtext.rs`) implement `Widget::min_content_width`, and
`grid.rs` dispatches via `cx.min_content_width(id)`.

## 2. ~~`TextInput::selection` doc~~ — DONE
Updated `TextInput::selection` / `sync_from_host` in `widget.rs` and `TextState` in `ui.rs` to state
character (rune) indices, matching Go `selStart`/`selEnd` (`FocusedText` / `SyncText`) and
`textfield.rs`/`textarea.rs`.

## 3. Colours: `widgets::ColorRef`
Go widgets hold `*gfx.Color` pointing into the theme map, so a theme change shows through. ui-text models this
as `widgets::ColorRef { Token(TokenRef) | Fixed(Color) }` (Label.color, Button.color, Panel.bg/border_color,
RichText.color, Span.color/bg). Proto should set `ColorRef::Token(TokenRef::parse(name))` for token names and
`ColorRef::Fixed(hex)` for literals. If ui-core prefers a shared type in theme.rs, ui-text will switch to it.

## 4. Tests waiting on other modules
- `selectionmenu_test`: the selection half passes (richtext.rs `selection_menu`); the menu half needs contextmenu.rs (ui-overlay).
- `default_test` (dialog Enter → default Button): needs Dialog + Glass (ui-overlay). Button implements
  `is_button` / `is_default_button`.
