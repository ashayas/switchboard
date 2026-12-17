//! Concrete `WidgetFactory` mapping all 27 Go wire widget types onto real `caution-ui` widgets.
use crate::{
    builder::Id,
    decode::{self, Property},
    ui_adapter::{Emit, WidgetFactory},
};
use caution_gfx::{self as gfx, Color, Corners, Fit, FontOpts};
use caution_ui::{
    containers::{Align, Axis, Dock, Flow, ScrollView, Stack},
    controls::{Progress, RadioGroup, Slider, Tabs},
    dialog::Dialog,
    extras::{ImageView, Select, ShaderPane},
    glass::Glass,
    grid::{Grid, GridTrack},
    richtext::{RichText, Span},
    splitview::SplitView,
    tableview::{CellKind, RowMeta, TableColumn, TableView},
    termgrid::{TermGrid, TermInput, TermMouse, TermRun, UnderStyle},
    textarea::TextArea,
    textfield::TextField,
    theme::{self, TokenRef},
    ui::warn_once,
    veil::Veil,
    widgets::{Button, Checkbox, ColorRef, Label, Panel, Shadow},
    Callback, Core, SizeKind, Ui, Widget, WidgetId,
};
use serde_json::{json, Map, Value};
use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::Arc};

/// Concrete widget factory backed by `caution-ui` widgets.
#[derive(Default)]
pub struct CautionWidgets;

impl CautionWidgets {
    pub fn new() -> Self {
        Self
    }
}

/// Resolve a decoded color into a live `ColorRef` (retaining theme tokens dynamically).
pub fn resolve_color_ref(c: &decode::Color) -> Option<ColorRef> {
    match c {
        decode::Color::Token(name) => {
            if theme::tok(name).is_none() {
                warn_once("unknown theme token", &format!("${name}"));
                return None;
            }
            Some(ColorRef::Token(TokenRef::parse(name)))
        }
        decode::Color::Hex(hex) => {
            if !gfx::valid_hex(hex) {
                warn_once("malformed hex color", hex);
            }
            Some(ColorRef::Fixed(gfx::hex(hex)))
        }
    }
}

fn opt_color_ref(c: &Option<decode::Color>) -> Option<ColorRef> {
    c.as_ref().and_then(resolve_color_ref)
}

fn opt_color(c: &Option<decode::Color>) -> Option<Color> {
    opt_color_ref(c).map(|r| r.get())
}

fn color_ref_or_ink(c: &Option<decode::Color>) -> ColorRef {
    opt_color_ref(c).unwrap_or(ColorRef::INK)
}

fn json_color(v: &Value) -> Option<Color> {
    decode::color(v).and_then(|c| resolve_color_ref(&c)).map(|r| r.get())
}

// ---------------------------------------------------------------------------
// WidgetFactory implementation

impl WidgetFactory for CautionWidgets {
    fn construct(&mut self, kind: &str) -> Box<dyn Widget> {
        match kind {
            "panel" => Box::new(Panel::new()),
            "label" => Box::new(Label::new("", gfx::new_font(13.0, FontOpts::default()), None)),
            "richtext" => Box::new(RichText::new(gfx::new_font(13.0, FontOpts::default()), None)),
            "button" => Box::new(Button::new("")),
            "checkbox" => Box::new(Checkbox::new("")),
            "textfield" => Box::new(TextField::new()),
            "textarea" => Box::new(TextArea::new()),
            "vstack" => Box::new(Stack::vstack()),
            "hstack" => Box::new(Stack::hstack()),
            "dock" => Box::new(Dock::new()),
            "flow" => Box::new(Flow::new()),
            "scroll" => Box::new(ScrollView::new()),
            "grid" => Box::new(Grid::new()),
            "split" => Box::new(SplitView::new()),
            "table" => Box::new(TableView::new()),
            "tree" => {
                let mut t = TableView::new();
                t.tree = true;
                Box::new(t)
            }
            "select" => Box::new(Select::new()),
            "progress" => Box::new(Progress::new()),
            "slider" => Box::new(Slider::new()),
            "radio" => Box::new(RadioGroup::new()),
            "tabs" => Box::new(Tabs::new()),
            "dialog" => Box::new(Dialog::new()),
            "image" => Box::new(ImageView::new()),
            "shader" => Box::new(ShaderPane::new()),
            "glass" => Box::new(Glass::new()),
            "veil" => Box::new(Veil::new()),
            "termgrid" => Box::new(TermGrid::new()),
            _ => Box::new(Panel::new()),
        }
    }

    fn initial_core(&self, kind: &str) -> Core {
        match kind {
            "scroll" => ScrollView::core(),
            "table" | "tree" => TableView::core(),
            _ => Core::default(),
        }
    }

    fn on_construct(
        &mut self,
        ui: &mut Ui,
        id: WidgetId,
        kind: &str,
        id_of: &Rc<RefCell<HashMap<WidgetId, Id>>>,
    ) {
        if kind == "glass" {
            if let Some(g) = ui.downcast_mut::<Glass>(id) {
                let map = id_of.clone();
                g.id_of = Some(Rc::new(move |_: &Ui, w: WidgetId| {
                    map.borrow().get(&w).copied().unwrap_or(0) as i32
                }));
            }
        }
    }

    fn owns_click(&self, ui: &Ui, id: WidgetId) -> bool {
        ui.is::<Button>(id)
    }

    fn focused(&self, ui: &Ui, id: WidgetId) -> bool {
        if let Some(tf) = ui.downcast::<TextField>(id) {
            return tf.focused;
        }
        if let Some(ta) = ui.downcast::<TextArea>(id) {
            return ta.field.focused;
        }
        false
    }

    fn set_prop(&mut self, ui: &mut Ui, id: WidgetId, name: &str, value: &Property) {
        if let Some(p) = ui.downcast_mut::<Panel>(id) {
            match (name, value) {
                ("bg", Property::Color(c)) => p.bg = opt_color_ref(c),
                ("borderColor", Property::Color(c)) => p.border_color = opt_color_ref(c),
                ("borderWidth", Property::Number(v)) => p.border_width = *v,
                ("radius", Property::Radius(r)) => {
                    p.radius = Corners {
                        tl: r[0],
                        tr: r[1],
                        br: r[2],
                        bl: r[3],
                    };
                }
                ("shadow", Property::Shadow(s)) => {
                    p.drop_shadow = s.as_ref().map(|s| Shadow {
                        blur: s.blur,
                        color: resolve_color_ref(&s.color)
                            .map(|r| r.get())
                            .unwrap_or_else(|| gfx::hex("#00000080")),
                        dx: s.dx,
                        dy: s.dy,
                    });
                }
                _ => {}
            }
            return;
        }

        if let Some(l) = ui.downcast_mut::<Label>(id) {
            match (name, value) {
                ("text", Property::Text(s)) => l.text = s.as_str().into(),
                ("size", Property::Number(v)) => {
                    let prev = &l.font;
                    l.font = gfx::new_font(
                        *v,
                        FontOpts {
                            weight: prev.weight,
                            italic: prev.italic,
                            mono: prev.mono,
                            family: prev.family.clone(),
                        },
                    );
                }
                ("weight", Property::Integer(v)) => {
                    let prev = &l.font;
                    l.font = gfx::new_font(
                        prev.size,
                        FontOpts {
                            weight: *v as i32,
                            italic: prev.italic,
                            mono: prev.mono,
                            family: prev.family.clone(),
                        },
                    );
                }
                ("italic", Property::Bool(v)) => {
                    let prev = &l.font;
                    l.font = gfx::new_font(
                        prev.size,
                        FontOpts {
                            weight: prev.weight,
                            italic: *v,
                            mono: prev.mono,
                            family: prev.family.clone(),
                        },
                    );
                }
                ("mono", Property::Bool(v)) => {
                    let prev = &l.font;
                    l.font = gfx::new_font(
                        prev.size,
                        FontOpts {
                            weight: prev.weight,
                            italic: prev.italic,
                            mono: *v,
                            family: prev.family.clone(),
                        },
                    );
                }
                ("font", Property::Text(s)) => {
                    let prev = &l.font;
                    l.font = gfx::new_font(
                        prev.size,
                        FontOpts {
                            weight: prev.weight,
                            italic: prev.italic,
                            mono: prev.mono,
                            family: s.as_str().into(),
                        },
                    );
                }
                ("color", Property::Color(c)) => l.color = color_ref_or_ink(c),
                ("selectable", Property::Bool(v)) => l.selectable = *v,
                ("wrap", Property::Bool(v)) => l.wrap = *v,
                _ => {}
            }
            return;
        }

        if ui.is::<RichText>(id) {
            if let ("spans", Property::Spans(sp)) = (name, value) {
                let spans: Vec<Span> = sp
                    .iter()
                    .map(|s| Span {
                        text: s.text.clone(),
                        bold: s.bold,
                        italic: s.italic,
                        mono: s.mono,
                        font: s.font.clone(),
                        color: opt_color_ref(&s.color),
                        bg: opt_color_ref(&s.bg),
                        action: s.action.clone(),
                        underline: s.underline,
                        tip: s.tip.clone(),
                    })
                    .collect();
                ui.with::<RichText, _>(id, |rt, ui| rt.set_spans(ui, id, spans));
                return;
            }
            if let Some(rt) = ui.downcast_mut::<RichText>(id) {
                match (name, value) {
                    ("size", Property::Number(v)) => {
                        let family = rt.font.family.clone();
                        rt.font = gfx::new_font(
                            *v,
                            FontOpts {
                                family,
                                ..Default::default()
                            },
                        );
                    }
                    ("font", Property::Text(s)) => {
                        let size = rt.font.size;
                        rt.font = gfx::new_font(
                            size,
                            FontOpts {
                                family: s.as_str().into(),
                                ..Default::default()
                            },
                        );
                    }
                    ("color", Property::Color(c)) => rt.color = color_ref_or_ink(c),
                    ("selectable", Property::Bool(v)) => rt.selectable = *v,
                    ("clickThrough", Property::Bool(v)) => rt.click_through = *v,
                    ("singleLine", Property::Bool(v)) => rt.single_line = *v,
                    _ => {}
                }
            }
            return;
        }

        if let Some(b) = ui.downcast_mut::<Button>(id) {
            match (name, value) {
                ("label", Property::Text(s)) => b.label = s.as_str().into(),
                ("primary", Property::Bool(v)) => b.primary = *v,
                ("default", Property::Bool(v)) => b.default = *v,
                ("radius", Property::OptionalNumber(v)) => b.radius = *v,
                ("icon", Property::Text(s)) => b.icon = s.clone(),
                ("color", Property::Color(c)) => b.color = opt_color_ref(c),
                _ => {}
            }
            return;
        }

        if let Some(cb) = ui.downcast_mut::<Checkbox>(id) {
            match (name, value) {
                ("label", Property::Text(s)) => cb.label = s.as_str().into(),
                ("checked", Property::Bool(v)) => cb.checked = *v,
                _ => {}
            }
            return;
        }

        if let Some(tf) = ui.downcast_mut::<TextField>(id) {
            set_textfield_prop(tf, name, value);
            return;
        }

        if let Some(ta) = ui.downcast_mut::<TextArea>(id) {
            match (name, value) {
                ("rows", Property::Integer(v)) => ta.rows = *v as i32,
                ("maxRows", Property::Integer(v)) => ta.max_rows = *v as i32,
                ("enterSends", Property::Bool(v)) => ta.enter_sends = *v,
                _ => set_textfield_prop(&mut ta.field, name, value),
            }
            return;
        }

        if let Some(s) = ui.downcast_mut::<Stack>(id) {
            match (name, value) {
                ("padding", Property::Number(v)) => s.padding = *v,
                ("spacing", Property::Number(v)) => s.spacing = *v,
                ("align", Property::Text(v)) => s.align = Align::parse(v),
                _ => {}
            }
            return;
        }

        if let Some(f) = ui.downcast_mut::<Flow>(id) {
            match (name, value) {
                ("padding", Property::Number(v)) => f.padding = *v,
                ("spacing", Property::Number(v)) => f.gap = *v,
                ("rowGap", Property::OptionalNumber(v)) => f.row_gap = *v,
                ("align", Property::Text(v)) => f.align = Align::parse(v),
                _ => {}
            }
            return;
        }

        if let Some(d) = ui.downcast_mut::<Dock>(id) {
            match (name, value) {
                ("padding", Property::Number(v)) => d.padding = *v,
                ("gap", Property::Number(v)) => d.gap = *v,
                _ => {}
            }
            return;
        }

        if let Some(sv) = ui.downcast_mut::<ScrollView>(id) {
            match (name, value) {
                ("insetBottom", Property::Number(v)) => sv.content_inset_bottom = *v,
                ("stickBottom", Property::Bool(v)) => sv.stick_bottom = *v,
                _ => {}
            }
            return;
        }

        if let Some(g) = ui.downcast_mut::<Grid>(id) {
            match (name, value) {
                ("columns", Property::Tracks(ts)) => {
                    g.columns = ts
                        .iter()
                        .map(|t| GridTrack {
                            kind: match t.kind.as_str() {
                                "fixed" => SizeKind::Fixed,
                                "fill" => SizeKind::Fill,
                                _ => SizeKind::Content,
                            },
                            px: t.px,
                            weight: t.weight,
                            align: Align::parse(&t.align),
                        })
                        .collect();
                }
                ("colGap", Property::Number(v)) => g.col_gap = *v,
                ("rowGap", Property::Number(v)) => g.row_gap = *v,
                _ => {}
            }
            return;
        }

        if let Some(sv) = ui.downcast_mut::<SplitView>(id) {
            match (name, value) {
                ("axis", Property::Text(s)) => {
                    sv.axis = if s == "v" { Axis::V } else { Axis::H };
                }
                ("pos", Property::Number(v)) => sv.pos = *v,
                ("pinEnd", Property::Bool(v)) => sv.pin_end = *v,
                ("minA", Property::Number(v)) => sv.min_a = *v,
                ("minB", Property::Number(v)) => sv.min_b = *v,
                _ => {}
            }
            return;
        }

        if let Some(tv) = ui.downcast_mut::<TableView>(id) {
            match (name, value) {
                ("columns", Property::Columns(cols)) => {
                    tv.set_columns(
                        cols.iter()
                            .map(|c| TableColumn {
                                key: c.key.as_str().into(),
                                title: c.title.as_str().into(),
                                weight: c.weight,
                                width: c.width,
                                kind: CellKind::parse(&c.kind),
                            })
                            .collect(),
                    );
                }
                ("rowCount", Property::Integer(v)) => tv.row_count = *v as i32,
                ("rowHeight", Property::Number(v)) => tv.row_height = *v,
                ("sortKey", Property::Text(s)) => tv.sort_key = s.as_str().into(),
                ("sortDir", Property::Text(s)) => tv.sort_dir = s.as_str().into(),
                ("selected", Property::Integer(v)) => tv.selected = *v as i32,
                ("rowKey", Property::Integer(v)) => tv.key_col = *v as i32,
                ("selectedKey", Property::Text(s)) => tv.selected_key = s.as_str().into(),
                _ => {}
            }
            return;
        }

        if let Some(p) = ui.downcast_mut::<Progress>(id) {
            if let ("value", Property::Number(v)) = (name, value) {
                p.value = *v;
            }
            return;
        }

        if let Some(s) = ui.downcast_mut::<Slider>(id) {
            match (name, value) {
                ("min", Property::Number(v)) => s.min = *v,
                ("max", Property::Number(v)) => s.max = *v,
                ("step", Property::Number(v)) => s.step = *v,
                ("value", Property::Number(v)) => s.value = *v,
                _ => {}
            }
            return;
        }

        if let Some(r) = ui.downcast_mut::<RadioGroup>(id) {
            match (name, value) {
                ("options", Property::Options(opts)) => {
                    r.options = opts.iter().map(|o| Arc::from(o.as_str())).collect();
                }
                ("selected", Property::Integer(v)) => r.selected = *v as i32,
                _ => {}
            }
            return;
        }

        if let Some(t) = ui.downcast_mut::<Tabs>(id) {
            match (name, value) {
                ("options", Property::Options(opts)) => {
                    t.options = opts.iter().map(|o| Arc::from(o.as_str())).collect();
                }
                ("selected", Property::Integer(v)) => t.selected = *v as i32,
                _ => {}
            }
            return;
        }

        if let Some(s) = ui.downcast_mut::<Select>(id) {
            match (name, value) {
                ("options", Property::Options(opts)) => {
                    s.options = opts.iter().map(|o| Arc::from(o.as_str())).collect();
                }
                ("selected", Property::Integer(v)) => s.selected = *v as i32,
                _ => {}
            }
            return;
        }

        if let Some(d) = ui.downcast_mut::<Dialog>(id) {
            match (name, value) {
                ("title", Property::Text(s)) => d.title = s.as_str().into(),
                ("cardWidth", Property::Number(v)) => d.card_w = *v,
                ("cardHeight", Property::Number(v)) => d.card_h = *v,
                _ => {}
            }
            return;
        }

        if let Some(iv) = ui.downcast_mut::<ImageView>(id) {
            match (name, value) {
                ("src", Property::Text(s)) => iv.src = s.as_str().into(),
                ("fit", Property::Text(s)) => {
                    iv.fit = match s.as_str() {
                        "cover" => Fit::Cover,
                        "fill" => Fit::Fill,
                        _ => Fit::Contain,
                    };
                }
                ("radius", Property::Radius(r)) => {
                    iv.radius = Corners {
                        tl: r[0],
                        tr: r[1],
                        br: r[2],
                        bl: r[3],
                    };
                }
                ("alt", Property::Text(s)) => iv.alt = s.clone(),
                _ => {}
            }
            return;
        }

        if let Some(sp) = ui.downcast_mut::<ShaderPane>(id) {
            match (name, value) {
                ("frag", Property::Text(s)) => sp.frag = s.as_str().into(),
                ("uniforms", Property::Floats(m)) => {
                    sp.uniforms = m.clone();
                }
                ("animate", Property::Bool(v)) => sp.animate = *v,
                _ => {}
            }
            return;
        }

        if let Some(g) = ui.downcast_mut::<Glass>(id) {
            if let ("hoverFill", Property::Color(c)) = (name, value) {
                g.hover_fill = opt_color(c);
            }
            return;
        }

        if ui.is::<TermGrid>(id) {
            if let ("cursor", Property::Json(v)) = (name, value) {
                ui.with::<TermGrid, _>(id, |tg, ui| {
                    let old_x = tg.caret.x;
                    let old_y = tg.caret.y;
                    tg.caret.x = v["x"].as_i64().unwrap_or(0) as i32;
                    tg.caret.y = v["y"].as_i64().unwrap_or(0) as i32;
                    tg.caret.cells = v["w"].as_i64().unwrap_or(0) as i32;
                    tg.caret.visible = v["v"].as_bool().unwrap_or(false);
                    tg.caret.blink = v["blink"].as_bool().unwrap_or(false);
                    tg.caret.shape = v["shape"].as_str().unwrap_or("").into();
                    tg.caret.ch = v["ch"].as_str().unwrap_or("").into();
                    tg.caret.fg = json_color(&v["f"]);
                    tg.caret.bg = json_color(&v["b"]);
                    if tg.caret.x != old_x || tg.caret.y != old_y {
                        tg.touch(ui);
                    }
                });
                return;
            }
            if let Some(tg) = ui.downcast_mut::<TermGrid>(id) {
                if let Some(y) = name.strip_prefix("line:").and_then(|s| s.parse::<usize>().ok()) {
                    if let Property::Json(Value::Array(arr)) = value {
                        let runs = arr
                            .iter()
                            .map(|r| TermRun {
                                x: r["x"].as_i64().unwrap_or(0) as i32,
                                text: r["text"].as_str().unwrap_or("").into(),
                                cells: r["cells"].as_i64().unwrap_or(0) as i32,
                                fg: json_color(&r["fg"]),
                                bg: json_color(&r["bg"]),
                                under_color: json_color(&r["under_color"]),
                                bold: r["bold"].as_bool().unwrap_or(false),
                                italic: r["italic"].as_bool().unwrap_or(false),
                                under: r["under"].as_bool().unwrap_or(false),
                                strike: r["strike"].as_bool().unwrap_or(false),
                                faint: r["faint"].as_bool().unwrap_or(false),
                                under_style: UnderStyle::parse(
                                    r["under_style"].as_str().unwrap_or(""),
                                ),
                            })
                            .collect();
                        tg.set_line(y, runs);
                    }
                    return;
                }
                match (name, value) {
                    ("size", Property::Number(v)) => tg.font_size = *v,
                    ("font", Property::Text(s)) => tg.family = s.as_str().into(),
                    ("pad" | "padding", Property::Number(v)) => tg.pad = *v,
                    ("fg", Property::Color(c)) => {
                        if let Some(col) = opt_color(c) {
                            tg.fg = col;
                        }
                    }
                    ("bg", Property::Color(c)) => {
                        if let Some(col) = opt_color(c) {
                            tg.bg = col;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn bind(&mut self, ui: &mut Ui, id: WidgetId, event: &str, emit: Option<Emit>) {
        if let Some(b) = ui.downcast_mut::<Button>(id) {
            if event == "click" {
                b.on_click = emit.map(|e| Rc::new(move |_: &mut Ui| e(vec![])) as Callback);
            }
            return;
        }
        if let Some(cb) = ui.downcast_mut::<Checkbox>(id) {
            if event == "toggle" {
                cb.on_toggle = emit.map(|e| {
                    Rc::new(move |_: &mut Ui, checked: bool| e(vec![json!(checked)]))
                        as Rc<dyn Fn(&mut Ui, bool)>
                });
            }
            return;
        }
        if let Some(rt) = ui.downcast_mut::<RichText>(id) {
            if event == "span-click" {
                rt.on_span_click = emit.map(|e| {
                    Rc::new(move |_: &mut Ui, action: &str| e(vec![json!(action)]))
                        as Rc<dyn Fn(&mut Ui, &str)>
                });
            }
            return;
        }
        if let Some(tf) = ui.downcast_mut::<TextField>(id) {
            bind_textfield(tf, event, emit);
            return;
        }
        if let Some(ta) = ui.downcast_mut::<TextArea>(id) {
            if event == "height" {
                ta.on_height = emit.map(|e| {
                    Rc::new(move |_: &mut Ui, h: f32| e(vec![json!(h)])) as Rc<dyn Fn(&mut Ui, f32)>
                });
            } else {
                bind_textfield(&mut ta.field, event, emit);
            }
            return;
        }
        if let Some(tv) = ui.downcast_mut::<TableView>(id) {
            match event {
                "visible-range" => {
                    tv.on_visible_range = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, start: i32, end: i32| {
                            e(vec![json!(start), json!(end)])
                        }) as Rc<dyn Fn(&mut Ui, i32, i32)>
                    });
                }
                "sort" => {
                    tv.on_sort = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, key: &str, asc: bool| {
                            e(vec![json!(key), json!(asc)])
                        }) as Rc<dyn Fn(&mut Ui, &str, bool)>
                    });
                }
                "row-select" => {
                    tv.on_row_select = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, row: i32, key: &str| {
                            e(vec![json!(row), json!(key)])
                        }) as Rc<dyn Fn(&mut Ui, i32, &str)>
                    });
                }
                "row-activate" => {
                    tv.on_row_activate = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, row: i32, key: &str| {
                            e(vec![json!(row), json!(key)])
                        }) as Rc<dyn Fn(&mut Ui, i32, &str)>
                    });
                }
                "toggle" => {
                    tv.on_toggle = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, row: i32, key: &str| {
                            e(vec![json!(row), json!(key)])
                        }) as Rc<dyn Fn(&mut Ui, i32, &str)>
                    });
                }
                "cell-activate" => {
                    tv.on_cell_activate = emit.map(|e| {
                        Rc::new(
                            move |_: &mut Ui, row: i32, key: &str, col: &str, value: &str| {
                                e(vec![json!(row), json!(key), json!(col), json!(value)])
                            },
                        ) as Rc<dyn Fn(&mut Ui, i32, &str, &str, &str)>
                    });
                }
                "col-resize" => {
                    tv.on_col_resize = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, key: &str, width: f32| {
                            e(vec![json!(key), json!(width)])
                        }) as Rc<dyn Fn(&mut Ui, &str, f32)>
                    });
                }
                _ => {}
            }
            return;
        }
        if let Some(s) = ui.downcast_mut::<Slider>(id) {
            match event {
                "input" => {
                    s.on_input = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, v: f32| e(vec![json!(v)]))
                            as Rc<dyn Fn(&mut Ui, f32)>
                    });
                }
                "commit" => {
                    s.on_commit = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, v: f32| e(vec![json!(v)]))
                            as Rc<dyn Fn(&mut Ui, f32)>
                    });
                }
                _ => {}
            }
            return;
        }
        if let Some(r) = ui.downcast_mut::<RadioGroup>(id) {
            if event == "select" {
                r.on_select = emit.map(|e| {
                    Rc::new(move |_: &mut Ui, i: i32| e(vec![json!(i)])) as Rc<dyn Fn(&mut Ui, i32)>
                });
            }
            return;
        }
        if let Some(t) = ui.downcast_mut::<Tabs>(id) {
            if event == "select" {
                t.on_select = emit.map(|e| {
                    Rc::new(move |_: &mut Ui, i: i32| e(vec![json!(i)])) as Rc<dyn Fn(&mut Ui, i32)>
                });
            }
            return;
        }
        if let Some(s) = ui.downcast_mut::<Select>(id) {
            if event == "select" {
                s.on_select = emit.map(|e| {
                    Rc::new(move |_: &mut Ui, i: i32| e(vec![json!(i)])) as Rc<dyn Fn(&mut Ui, i32)>
                });
            }
            return;
        }
        if let Some(d) = ui.downcast_mut::<Dialog>(id) {
            if event == "dismiss" {
                d.on_dismiss = emit.map(|e| Rc::new(move |_: &mut Ui| e(vec![])) as Callback);
            }
            return;
        }
        if let Some(v) = ui.downcast_mut::<Veil>(id) {
            if event == "dismiss" {
                v.on_dismiss = emit.map(|e| Rc::new(move |_: &mut Ui| e(vec![])) as Callback);
            }
            return;
        }
        if let Some(sv) = ui.downcast_mut::<SplitView>(id) {
            if event == "split-resize" {
                sv.on_resize = emit.map(|e| {
                    Rc::new(move |_: &mut Ui, pos: f32| e(vec![json!(pos)]))
                        as Rc<dyn Fn(&mut Ui, f32)>
                });
            }
            return;
        }
        if let Some(g) = ui.downcast_mut::<Glass>(id) {
            match event {
                "pick" => {
                    g.on_pick = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, x: f32, y: f32, target: i32| {
                            e(vec![json!(x), json!(y), json!(target)])
                        }) as Rc<dyn Fn(&mut Ui, f32, f32, i32)>
                    });
                }
                "drag" => {
                    g.on_drag_to = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, x: f32, y: f32| e(vec![json!(x), json!(y)]))
                            as Rc<dyn Fn(&mut Ui, f32, f32)>
                    });
                }
                "drop" => {
                    g.on_drop_at = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, x: f32, y: f32| e(vec![json!(x), json!(y)]))
                            as Rc<dyn Fn(&mut Ui, f32, f32)>
                    });
                }
                "wheel" => {
                    g.on_wheel_at = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, x: f32, y: f32, dx: f32, dy: f32| {
                            e(vec![json!(x), json!(y), json!(dx), json!(dy)])
                        }) as Rc<dyn Fn(&mut Ui, f32, f32, f32, f32)>
                    });
                }
                "rpick" => {
                    g.on_r_pick = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, x: f32, y: f32| e(vec![json!(x), json!(y)]))
                            as Rc<dyn Fn(&mut Ui, f32, f32)>
                    });
                }
                "rdrag" => {
                    g.on_r_drag_to = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, x: f32, y: f32| e(vec![json!(x), json!(y)]))
                            as Rc<dyn Fn(&mut Ui, f32, f32)>
                    });
                }
                "rdrop" => {
                    g.on_r_drop_at = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, x: f32, y: f32| e(vec![json!(x), json!(y)]))
                            as Rc<dyn Fn(&mut Ui, f32, f32)>
                    });
                }
                _ => {}
            }
            return;
        }
        if let Some(tg) = ui.downcast_mut::<TermGrid>(id) {
            match event {
                "term-input" => {
                    tg.on_input = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, input: TermInput| {
                            let v = match input {
                                TermInput::Text { t, paste: true } => {
                                    json!({"t": t, "paste": true})
                                }
                                TermInput::Text { t, paste: false } => json!({"t": t}),
                                TermInput::Key { k, ctrl, alt, shift } => {
                                    json!({"k": k, "ctrl": ctrl, "alt": alt, "shift": shift})
                                }
                            };
                            e(vec![v]);
                        }) as Rc<dyn Fn(&mut Ui, TermInput)>
                    });
                }
                "term-focus" => {
                    tg.on_focus = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, f: bool| e(vec![json!(f)]))
                            as Rc<dyn Fn(&mut Ui, bool)>
                    });
                }
                "term-mouse" => {
                    tg.on_mouse = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, m: TermMouse| {
                            let mut obj = Map::new();
                            obj.insert("kind".into(), json!(m.kind));
                            obj.insert("x".into(), json!(m.x));
                            obj.insert("y".into(), json!(m.y));
                            obj.insert("button".into(), json!(m.button));
                            if let Some(v) = m.count {
                                obj.insert("count".into(), json!(v));
                            }
                            if let Some(v) = m.ctrl {
                                obj.insert("ctrl".into(), json!(v));
                            }
                            if let Some(v) = m.shift {
                                obj.insert("shift".into(), json!(v));
                            }
                            if let Some(v) = m.alt {
                                obj.insert("alt".into(), json!(v));
                            }
                            if let Some(v) = m.dx {
                                obj.insert("dx".into(), json!(v));
                            }
                            if let Some(v) = m.dy {
                                obj.insert("dy".into(), json!(v));
                            }
                            e(vec![Value::Object(obj)]);
                        }) as Rc<dyn Fn(&mut Ui, TermMouse)>
                    });
                }
                "grid-size" => {
                    tg.on_grid_size = emit.map(|e| {
                        Rc::new(move |_: &mut Ui, cols: i32, rows: i32| {
                            e(vec![json!(cols), json!(rows)])
                        }) as Rc<dyn Fn(&mut Ui, i32, i32)>
                    });
                }
                _ => {}
            }
        }
    }

    fn dragging(&self, ui: &Ui, id: WidgetId) -> bool {
        ui.downcast::<Slider>(id).is_some_and(|s| s.dragging)
    }

    fn command(&mut self, ui: &mut Ui, id: WidgetId, cmd: &str, value: &str) {
        if ui.is::<TextField>(id) {
            ui.with::<TextField, _>(id, |tf, ui| match cmd {
                "clear" => tf.force_clear(ui, id),
                "insert" => tf.insert(ui, id, value),
                "value" => tf.force_value(ui, id, value),
                _ => {}
            });
            return;
        }
        if ui.is::<TextArea>(id) {
            ui.with::<TextArea, _>(id, |ta, ui| match cmd {
                "clear" => ta.force_clear(ui, id),
                "insert" => ta.field.insert(ui, id, value),
                "value" => ta.field.force_value(ui, id, value),
                _ => {}
            });
        }
    }

    fn rows(
        &mut self,
        ui: &mut Ui,
        id: WidgetId,
        start: i64,
        rows: &Value,
        meta: &Value,
        reset: bool,
    ) {
        if !ui.is::<TableView>(id) {
            return;
        }
        let rows_vec: Vec<Vec<Arc<str>>> = rows
            .as_array()
            .map(|arr| {
                arr.iter()
                    .map(|row| {
                        row.as_array()
                            .map(|cells| {
                                cells
                                    .iter()
                                    .map(|c| Arc::from(c.as_str().unwrap_or("")))
                                    .collect()
                            })
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .unwrap_or_default();
        let meta_vec: Vec<RowMeta> = meta
            .as_array()
            .map(|arr| {
                arr.iter()
                    .map(|m| RowMeta {
                        key: m["key"].as_str().unwrap_or("").into(),
                        depth: m["d"].as_i64().unwrap_or(0) as i32,
                        expandable: m["k"].as_bool().unwrap_or(false),
                        expanded: m["x"].as_bool().unwrap_or(false),
                    })
                    .collect()
            })
            .unwrap_or_default();
        ui.with::<TableView, _>(id, |tv, ui| {
            tv.apply_rows(ui, id, start as i32, rows_vec, meta_vec, reset);
        });
    }
}

fn set_textfield_prop(tf: &mut TextField, name: &str, value: &Property) {
    match (name, value) {
        ("radius", Property::OptionalNumber(v)) => tf.radius = *v,
        ("value", Property::Text(s)) => tf.value = s.clone(),
        ("placeholder", Property::Text(s)) => tf.placeholder = s.as_str().into(),
        ("size", Property::Number(v)) => tf.font_size = *v,
        ("mono", Property::Bool(v)) => tf.mono = *v,
        ("font", Property::Text(s)) => tf.family = s.as_str().into(),
        ("sensitive", Property::Bool(v)) => tf.sensitive = *v,
        ("navKeys", Property::Bool(v)) => tf.nav_keys = *v,
        ("debounce", Property::OptionalNumber(v)) => tf.debounce = *v,
        _ => {}
    }
}

fn bind_textfield(tf: &mut TextField, event: &str, emit: Option<Emit>) {
    match event {
        "input" => {
            tf.on_input = emit.map(|e| {
                Rc::new(move |_: &mut Ui, v: &str| e(vec![json!(v)])) as Rc<dyn Fn(&mut Ui, &str)>
            });
        }
        "commit" => {
            tf.on_commit = emit.map(|e| {
                Rc::new(move |_: &mut Ui, v: &str| e(vec![json!(v)])) as Rc<dyn Fn(&mut Ui, &str)>
            });
        }
        "submit" => {
            tf.on_submit = emit.map(|e| {
                Rc::new(move |_: &mut Ui, v: &str| e(vec![json!(v)])) as Rc<dyn Fn(&mut Ui, &str)>
            });
        }
        "large-paste" => {
            tf.on_large_paste = emit.map(|e| {
                Rc::new(move |_: &mut Ui, v: &str| e(vec![json!(v)])) as Rc<dyn Fn(&mut Ui, &str)>
            });
        }
        "nav" => {
            tf.on_nav = emit.map(|e| {
                Rc::new(move |_: &mut Ui, dir: i32| e(vec![json!(dir)])) as Rc<dyn Fn(&mut Ui, i32)>
            });
        }
        "dismiss" => {
            tf.on_dismiss = emit.map(|e| Rc::new(move |_: &mut Ui| e(vec![])) as Callback);
        }
        "tab" => {
            tf.on_tab = emit.map(|e| {
                Rc::new(move |_: &mut Ui, shift: bool, v: &str, caret: usize| {
                    e(vec![json!(shift), json!(v), json!(caret)])
                }) as Rc<dyn Fn(&mut Ui, bool, &str, usize)>
            });
        }
        _ => {}
    }
}
