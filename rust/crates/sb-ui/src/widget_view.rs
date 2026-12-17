//! Port of widget_view.go: inline interactive and data widgets inside the focus transcript
//! (table, progress, keyvalue, chart, buttons, form, shader, image).
//! Uses canonical `sb_widget::*` types.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use caution::{
    button, grid, hstack, label, panel, radio, rich_text, scroll, select, shader, text_field, textarea, vstack, Align,
    GridCol, Node, Session, Span, A, FX,
};
use sb_widget::{
    Answer as WidgetAnswer, Buttons as ButtonsWidget, Chart as ChartWidget, Form as FormWidget,
    KeyValue as KeyValueWidget, Progress as ProgressWidget, Series as ChartSeries, Shader as ShaderWidget,
    Table as TableWidget, Widget,
};

use crate::image_widget::build_image_widget;

/// Minimum interval between redraws of an updating widget (Go `widgetRedraw`).
pub const WIDGET_REDRAW: Duration = Duration::from_millis(250);

/// Re-export Go `widget.EventLabel`.
pub use sb_widget::event_label as widget_event_label;

/// Go `toneColor`.
pub fn tone_color<'a>(t: &str, fallback: &'a str) -> &'a str {
    match t {
        "good" => "$stReady",
        "warn" => "$stNeed",
        "bad" => "$stFail",
        _ => fallback,
    }
}

/// Go `wtext`: selectable RichText span used throughout widget cards.
pub fn wtext(s: &str, size: f64, color: &str, mono: bool) -> Node {
    let mut sp = Span::new(s);
    if mono {
        sp = sp.mono();
    }
    rich_text([sp]).font_size(size).color(color).selectable()
}

/// Context passed when rendering an image widget inside a card.
pub struct ImageRenderCtx<'a> {
    pub avail: Option<f64>,
    pub session: Option<&'a Session>,
    pub root: Option<&'a Node>,
    pub on_open: Rc<dyn Fn(Widget)>,
}

/// Go `(*focusView).widgetCard`: renders any widget kind inside its bordered 8px-radius card.
pub fn widget_card(
    w: &Widget,
    ans: Option<&WidgetAnswer>,
    answer: impl Fn(WidgetAnswer) + 'static,
    img_ctx: Option<ImageRenderCtx<'_>>,
) -> Node {
    let card = vstack()
        .gap(10.0)
        .pad(14.0)
        .align(Align::Stretch)
        .border("$edge", 1.0)
        .radius(8.0);
    if !w.title.is_empty() {
        card.add(
            rich_text([Span::new(&w.title)])
                .font_size(13.0)
                .weight(600)
                .color(tone_color(&w.tone, "$ink"))
                .selectable(),
        );
    }
    match w.kind.as_str() {
        "table" => {
            if let Some(t) = &w.table {
                card.add(table_widget(t));
            }
        }
        "progress" => {
            if let Some(p) = &w.progress {
                card.add(progress_widget(p));
            }
        }
        "keyvalue" => {
            if let Some(k) = &w.key_value {
                card.add(key_value_widget(k));
            }
        }
        "chart" => {
            if let Some(c) = &w.chart {
                card.add(chart_widget(c));
            }
        }
        "buttons" => {
            if let Some(b) = &w.buttons {
                card.add(buttons_widget(b, ans, answer));
            }
        }
        "form" => {
            if let Some(fm) = &w.form {
                card.add(form_widget(fm, ans, answer));
            }
        }
        "shader" => {
            if let Some(s) = &w.shader {
                card.add(shader_widget(s));
            }
        }
        "image" => {
            if let Some(im) = &w.image {
                let w_clone = w.clone();
                if let Some(ctx) = img_ctx {
                    let on_open = ctx.on_open.clone();
                    card.add(build_image_widget(im, ctx.avail, ctx.session, ctx.root, move || {
                        on_open(w_clone.clone())
                    }));
                } else {
                    card.add(build_image_widget(im, None, None, None, || {}));
                }
            }
        }
        _ => {}
    }
    card
}

/// Go `shaderWidget`.
pub fn shader_widget(s: &ShaderWidget) -> Node {
    let mut fx = FX::new(&s.frag).animate(s.animate);
    for (k, &v) in &s.uniforms {
        fx = fx.uniform(k, v);
    }
    shader(fx).h(s.height).radius(4.0).clips()
}

/// Go `tableWidget`.
pub fn table_widget(t: &TableWidget) -> Node {
    let cols: Vec<GridCol> = t
        .columns
        .iter()
        .map(|c| {
            let align = if c.align == "right" { Align::End } else { Align::Start };
            GridCol::fill(1.0).align(align)
        })
        .collect();
    let g = grid(cols).col_gap(16.0).row_gap(6.0);
    for c in &t.columns {
        g.add(wtext(&c.title, 12.0, "$inkFaint", false).weight(600));
    }
    for r in &t.rows {
        for (j, cell) in r.cells.iter().enumerate() {
            let mono = t.columns.get(j).is_some_and(|c| c.mono);
            g.add(wtext(cell, 13.0, tone_color(&r.tone, "$ink"), mono));
        }
    }
    if t.rows.is_empty() {
        return vstack()
            .gap(6.0)
            .align(Align::Stretch)
            .kids([g, wtext("No rows", 12.0, "$inkFaint", false)]);
    }
    if t.rows.len() <= 15 {
        return g;
    }
    scroll().h(400.0).kids([vstack()
        .align(Align::Stretch)
        .anchor(A::new().left(0.0).right(12.0).top(0.0))
        .kids([g])])
}

/// Go `meter`.
pub fn meter(frac: f64, color: &str, h: f64) -> Node {
    let frac = frac.clamp(0.0, 1.0);
    hstack().h(h).radius(h / 2.0).bg("$panelInset").clips().kids([
        panel().fill(frac.max(1e-4)).h(h).bg(color),
        panel().fill((1.0 - frac).max(1e-4)).h(h),
    ])
}

/// Go `progressWidget`.
pub fn progress_widget(p: &ProgressWidget) -> Node {
    let col = vstack().gap(10.0).align(Align::Stretch);
    for b in &p.bars {
        col.add(vstack().gap(4.0).align(Align::Stretch).kids([
            hstack().gap(8.0).kids([
                wtext(&b.label, 13.0, "$ink", false).fill(1.0),
                wtext(&format!("{}%", (b.value * 100.0).round() as i64), 12.0, "$inkDim", true),
            ]),
            meter(b.value, tone_color(&b.tone, "$accent"), 6.0),
        ]));
    }
    col
}

/// Go `keyValueWidget`.
pub fn key_value_widget(k: &KeyValueWidget) -> Node {
    let g = grid([GridCol::content(), GridCol::fill(1.0)])
        .col_gap(16.0)
        .row_gap(6.0);
    for it in &k.items {
        g.add(wtext(&it.key, 13.0, "$inkDim", false));
        g.add(wtext(&it.value, 13.0, tone_color(&it.tone, "$ink"), false));
    }
    g
}

fn series_color(s: &ChartSeries, i: usize) -> &str {
    tone_color(&s.tone, if i % 2 == 0 { "$accent" } else { "$phRead" })
}

/// Go `fmtNum`: short decimal or 4-sig-fig `%g` representation + unit.
pub fn fmt_num(v: f64, unit: &str) -> String {
    let mut s = format!("{v}");
    let a = v.abs();
    if a >= 1000.0 || (a > 0.0 && a < 0.01) || s.len() > 9 {
        s = format_g4(v);
    }
    format!("{s}{unit}")
}

fn format_g4(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    if !v.is_finite() {
        return sb_core::style::go_float(v);
    }
    let exp = v.abs().log10().floor() as i32;
    if (-4..4).contains(&exp) {
        let decimals = (3 - exp).max(0) as usize;
        let s = format!("{v:.decimals$}");
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s
        }
    } else {
        let s = format!("{v:.3e}");
        let (mant, e) = s.split_once('e').unwrap();
        let mant = mant.trim_end_matches('0').trim_end_matches('.');
        let e: i32 = e.parse().unwrap_or(0);
        format!("{mant}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs())
    }
}

/// Go `chartWidget`: horizontal bar chart or dot/line plot.
pub fn chart_widget(c: &ChartWidget) -> Node {
    let col = vstack().gap(10.0).align(Align::Stretch);
    if c.series.is_empty() || c.series[0].values.is_empty() {
        return col;
    }
    if c.series.len() > 1 || !c.series[0].name.is_empty() {
        let legend = hstack().gap(14.0).align(Align::Center);
        for (i, s) in c.series.iter().enumerate() {
            legend.add(hstack().gap(6.0).align(Align::Center).kids([
                panel().w(10.0).h(10.0).radius(2.0).bg(series_color(s, i)),
                wtext(&s.name, 12.0, "$inkDim", false),
            ]));
        }
        col.add(legend);
    }
    let (mut lo, mut hi) = (0.0f64, 0.0f64);
    for s in &c.series {
        for &v in &s.values {
            lo = lo.min(v);
            hi = hi.max(v);
        }
    }
    let span = if hi - lo == 0.0 { 1.0 } else { hi - lo };

    if c.typ == "bar" {
        let g = grid([GridCol::content(), GridCol::fill(1.0), GridCol::content().align(Align::End)])
            .col_gap(10.0)
            .row_gap(6.0);
        for i in 0..c.series[0].values.len() {
            let lbl = c.labels.get(i).map(String::as_str).unwrap_or("");
            let bars = vstack().gap(2.0).align(Align::Stretch);
            let mut vals = Vec::with_capacity(c.series.len());
            for (si, s) in c.series.iter().enumerate() {
                let v = s.values.get(i).copied().unwrap_or(0.0);
                bars.add(meter((v - lo) / span, series_color(s, si), 10.0));
                vals.push(fmt_num(v, &c.unit));
            }
            g.add(wtext(lbl, 12.0, "$inkDim", false));
            g.add(bars);
            g.add(wtext(&vals.join(" / "), 12.0, "$inkDim", true));
        }
        col.add(g);
        return col;
    }

    const PLOT_H: f64 = 120.0;
    let plot = hstack().gap(1.0).h(PLOT_H).align(Align::Stretch);
    for i in 0..c.series[0].values.len() {
        let cell = panel().fill(1.0).h(PLOT_H);
        for (si, s) in c.series.iter().enumerate() {
            let v = s.values.get(i).copied().unwrap_or(0.0);
            let y = (v - lo) / span * (PLOT_H - 4.0);
            cell.add(
                panel()
                    .h(4.0)
                    .radius(2.0)
                    .bg(series_color(s, si))
                    .anchor(A::new().left(0.0).right(0.0).bottom(y)),
            );
        }
        if let Some(lbl) = c.labels.get(i) {
            let vals: Vec<String> = c
                .series
                .iter()
                .map(|s| fmt_num(s.values.get(i).copied().unwrap_or(0.0), &c.unit))
                .collect();
            cell.tip(format!("{lbl}: {}", vals.join(" / ")));
        }
        plot.add(cell);
    }
    let axis = vstack().w(64.0).h(PLOT_H).kids([
        wtext(&fmt_num(hi, &c.unit), 11.0, "$inkFaint", true),
        panel().fill(1.0),
        wtext(&fmt_num(lo, &c.unit), 11.0, "$inkFaint", true),
    ]);
    col.add(hstack().gap(8.0).align(Align::Stretch).kids([
        axis,
        panel()
            .fill(1.0)
            .h(PLOT_H)
            .bg("$panelInset")
            .radius(4.0)
            .clips()
            .kids([plot.anchor(A::fill())]),
    ]));
    if let (Some(first), Some(last)) = (c.labels.first(), c.labels.last()) {
        col.add(hstack().kids([
            panel().w(72.0),
            wtext(first, 11.0, "$inkFaint", false),
            panel().fill(1.0),
            wtext(last, 11.0, "$inkFaint", false),
        ]));
    }
    col
}

/// Go `buttonsWidget`.
pub fn buttons_widget(
    b: &ButtonsWidget,
    ans: Option<&WidgetAnswer>,
    answer: impl Fn(WidgetAnswer) + 'static,
) -> Node {
    let col = vstack().gap(10.0).align(Align::Stretch);
    if !b.prompt.is_empty() {
        col.add(wtext(&b.prompt, 13.0, "$ink", false));
    }
    if let Some(ans) = ans {
        col.add(wtext(&format!("You chose “{}”", ans.clicked), 13.0, "$inkDim", false));
        return col;
    }
    let row = hstack().gap(8.0).align(Align::Center);
    let sent = Rc::new(Cell::new(false));
    let answer: Rc<dyn Fn(WidgetAnswer)> = Rc::new(answer);
    for x in &b.buttons {
        let lbl = x.label.clone();
        let sent = sent.clone();
        let answer = answer.clone();
        let btn = button(&lbl).on_click(move || {
            if !sent.get() {
                sent.set(true);
                answer(WidgetAnswer { clicked: lbl.clone(), ..Default::default() });
            }
        });
        let c = tone_color(&x.tone, "");
        if !c.is_empty() {
            btn.color(c);
        }
        row.add(btn);
    }
    col.add(row);
    col
}

/// Go `formWidget`.
pub fn form_widget(
    fm: &FormWidget,
    ans: Option<&WidgetAnswer>,
    answer: impl Fn(WidgetAnswer) + 'static,
) -> Node {
    let g = grid([GridCol::content(), GridCol::fill(1.0)])
        .col_gap(14.0)
        .row_gap(8.0);
    if let Some(ans) = ans {
        for x in &fm.fields {
            g.add(wtext(&x.label, 13.0, "$inkDim", false));
            let v = ans.values.get(&x.name).map(String::as_str).unwrap_or("");
            if v.is_empty() {
                g.add(wtext("(empty)", 13.0, "$inkFaint", false));
            } else {
                g.add(wtext(v, 13.0, "$ink", false));
            }
        }
        return vstack()
            .gap(8.0)
            .align(Align::Stretch)
            .kids([g, wtext("Submitted", 12.0, "$inkFaint", false)]);
    }

    let vals: Rc<RefCell<HashMap<String, String>>> = Rc::new(RefCell::new(HashMap::new()));
    let err_l = label("").font_size(12.0).color("$stFail");
    let sent = Rc::new(Cell::new(false));
    let answer: Rc<dyn Fn(WidgetAnswer)> = Rc::new(answer);
    let fields_meta = fm.fields.clone();

    let submit: Rc<dyn Fn()> = {
        let vals = vals.clone();
        let err_l = err_l.clone();
        let sent = sent.clone();
        let answer = answer.clone();
        let fields_meta = fields_meta.clone();
        Rc::new(move || {
            if sent.get() {
                return;
            }
            let map = vals.borrow();
            for x in &fields_meta {
                if x.required && map.get(&x.name).map(|s| s.trim()).unwrap_or("").is_empty() {
                    err_l.set_text(format!("Fill in {}.", x.label));
                    return;
                }
            }
            sent.set(true);
            let mut out = HashMap::new();
            for x in &fields_meta {
                out.insert(x.name.clone(), map.get(&x.name).cloned().unwrap_or_default());
            }
            drop(map);
            answer(WidgetAnswer { values: out, ..Default::default() });
        })
    };

    for x in &fm.fields {
        let name = x.name.clone();
        vals.borrow_mut().insert(name.clone(), x.default_value.clone());
        let mut lbl = x.label.clone();
        if x.required {
            lbl.push_str(" *");
        }
        g.add(wtext(&lbl, 13.0, "$inkDim", false));
        match x.kind.as_str() {
            "text" => {
                let fld = text_field(&x.default_value).placeholder(&x.placeholder);
                {
                    let vals = vals.clone();
                    let name = name.clone();
                    fld.on_input(move |s| {
                        vals.borrow_mut().insert(name.clone(), s.to_string());
                    });
                }
                {
                    let vals = vals.clone();
                    let name = name.clone();
                    let submit = submit.clone();
                    fld.on_submit(move |s| {
                        vals.borrow_mut().insert(name.clone(), s.to_string());
                        submit();
                    });
                }
                g.add(fld);
            }
            "textarea" => {
                let fld = textarea(&x.default_value).placeholder(&x.placeholder).rows(x.rows);
                let vals = vals.clone();
                let name = name.clone();
                fld.on_input(move |s| {
                    vals.borrow_mut().insert(name.clone(), s.to_string());
                });
                g.add(fld);
            }
            "choice" => {
                if !x.options.is_empty() {
                    let sel = x.options.iter().position(|o| o == &x.default_value).unwrap_or(0);
                    let opts = x.options.clone();
                    vals.borrow_mut().insert(name.clone(), opts[sel].clone());
                    let vals = vals.clone();
                    let name = name.clone();
                    let pick = move |i: i32| {
                        if let Some(opt) = (i >= 0).then(|| opts.get(i as usize)).flatten() {
                            vals.borrow_mut().insert(name.clone(), opt.clone());
                        }
                    };
                    if x.options.len() <= 4 {
                        g.add(radio(x.options.iter().map(String::as_str), sel as i32).on_select(pick));
                    } else {
                        g.add(select(x.options.iter().map(String::as_str), sel as i32).on_select(pick));
                    }
                }
            }
            _ => {}
        }
    }

    let submit_label = if fm.submit_label.is_empty() { "Submit" } else { &fm.submit_label };
    vstack().gap(10.0).align(Align::Stretch).kids([
        g,
        hstack()
            .gap(10.0)
            .align(Align::Center)
            .kids([button(submit_label).on_click(move || submit()), err_l]),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use sb_widget::{Bar, Column};

    #[test]
    fn fmt_num_and_tones() {
        assert_eq!(tone_color("good", "$ink"), "$stReady");
        assert_eq!(tone_color("warn", "$ink"), "$stNeed");
        assert_eq!(tone_color("bad", "$ink"), "$stFail");
        assert_eq!(tone_color("", "$ink"), "$ink");
        assert_eq!(fmt_num(42.0, "ms"), "42ms");
        assert_eq!(fmt_num(1234.5, ""), "1234");
        assert_eq!(fmt_num(1234.6, ""), "1235");
        assert_eq!(fmt_num(0.0012346, ""), "0.001235");
        assert_eq!(fmt_num(123456.0, ""), "1.235e+05");
    }

    #[test]
    fn event_label_parses_button_and_form() {
        assert_eq!(
            widget_event_label(r#"<switchboard-widget id="w1" kind="buttons">{"clicked":"Ship it"}</switchboard-widget>"#),
            "Clicked “Ship it”"
        );
        assert_eq!(
            widget_event_label(r#"<switchboard-widget id="w2" kind="form">{"values":{"a":"b"}}</switchboard-widget>"#),
            "Submitted a form"
        );
        assert_eq!(widget_event_label("plain text"), "plain text");
    }

    #[test]
    fn renders_all_widget_kinds() {
        let w = Widget {
            id: "w1".into(),
            kind: "progress".into(),
            title: "Build".into(),
            progress: Some(ProgressWidget {
                bars: vec![Bar { label: "Compile".into(), value: 0.75, tone: "good".into() }],
            }),
            ..Default::default()
        };
        let card = widget_card(&w, None, |_| {}, None);
        assert_eq!(card.children().len(), 2);

        let tbl = Widget {
            id: "w2".into(),
            kind: "table".into(),
            table: Some(TableWidget {
                columns: vec![Column { title: "Name".into(), mono: false, align: "left".into() }],
                rows: vec![],
            }),
            ..Default::default()
        };
        let card2 = widget_card(&tbl, None, |_| {}, None);
        assert_eq!(card2.children().len(), 1);
    }
}
