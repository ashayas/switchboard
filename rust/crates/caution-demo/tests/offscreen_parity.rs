//! Direct `caution-ui` + `caution-text` + `caution-gpu::Offscreen` parity and damage tests.
//!
//! These exercise the real rendering stack end-to-end (layout -> DisplayList -> wgpu/Metal
//! offscreen 2x PNG) for scenes whose widgets have all landed in `caution-ui` (no `Select`,
//! `Image`, `ShaderPane`, or `caution::native::run` bridge required yet).
//!
//! Run:
//!   cargo test -p caution-demo --features gpu --test offscreen_parity -- --nocapture --test-threads=1
//! Optionally dump PNGs for `tools/pixdiff.py`:
//!   CAUTION_SHOT_DIR=/tmp/rs-offscreen cargo test -p caution-demo --features gpu --test offscreen_parity -- --nocapture --test-threads=1
#![cfg(feature = "gpu")]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use caution_gfx::{self as gfx, corner_radius, hex, new_font, r, DisplayList, Font, FontOpts};
use caution_gpu::Offscreen;
use caution_text::{parse_font, Registry, Shaper};
use caution_ui::containers::{Align, Axis, Dock, Stack};
use caution_ui::dialog::Dialog;
use caution_ui::richtext::{RichText, Span};
use caution_ui::tableview::{CellKind, RowMeta, TableColumn, TableView};
use caution_ui::termgrid::{TermCursor, TermGrid, TermRun, UnderStyle};
use caution_ui::textarea::TextArea;
use caution_ui::textfield::TextField;
use caution_ui::theme::{apply_theme, color, reset_theme, TokenRef, T};
use caution_ui::veil::Veil;
use caution_ui::widgets::{Button, Checkbox, ColorRef, Label, Panel, Shadow};
use caution_ui::{Anchors, Core, DockSide, Effect, Ui, WidgetId};

const MIDNIGHT: [(&str, &str); 13] = [
    ("bg", "#16181d"), ("ink", "#e8eaf0"), ("inkDim", "#9aa3b2"), ("inkFaint", "#6b7280"),
    ("panel", "#262b33"), ("panelAlt", "#20252c"), ("panelInset", "#1b1f26"),
    ("edge", "#3a4150"), ("edgeSoft", "#333a46"), ("titlebar", "#2e343e"),
    ("control", "#2e343e"), ("controlEdge", "#4a5262"), ("accent", "#4f8cff"),
];

const LIGHT: [(&str, &str); 13] = [
    ("bg", "#eef0f4"), ("ink", "#1b1e24"), ("inkDim", "#5b6472"), ("inkFaint", "#8a93a2"),
    ("panel", "#ffffff"), ("panelAlt", "#f7f8fa"), ("panelInset", "#eceef2"),
    ("edge", "#d4d9e0"), ("edgeSoft", "#e2e6ec"), ("titlebar", "#e8ebef"),
    ("control", "#f1f2f5"), ("controlEdge", "#c6cdd7"), ("accent", "#2563eb"),
];

fn core_with(f: impl FnOnce(&mut Core)) -> Core {
    let mut c = Core::default();
    f(&mut c);
    c
}

fn real_ui_with(reg: Registry) -> Ui {
    let shaper = Mutex::new(Shaper::new(reg));
    let mut u = Ui::new();
    u.measure = Some(Arc::new(move |f: &Font, s: &str| shaper.lock().unwrap().shape(f, 2.0, s)));
    u
}

fn tok(t: T) -> ColorRef {
    ColorRef::Token(TokenRef::Builtin(t))
}

fn font(size: f32, weight: i32) -> Font {
    new_font(size, FontOpts { weight, ..Default::default() })
}

fn header(u: &mut Ui, title: &str, h: f32, fsize: f32) -> WidgetId {
    let bar = u.create_with(
        Panel { bg: Some(tok(T::PanelAlt)), ..Panel::new() },
        core_with(|c| {
            c.dock = DockSide::Top;
            c.height = Some(h);
        }),
    );
    let lbl = u.create_with(
        Label::new(title, font(fsize, 600), None),
        core_with(|c| c.anchors = Some(Anchors { left: Some(18.0), center_y: Some(0.0), ..Default::default() })),
    );
    u.add(bar, lbl);
    bar
}

fn build_arc(u: &mut Ui, w: f32, h: f32) -> Arc<DisplayList> {
    let src = u.build_frame(w, h);
    let mut dl = DisplayList::new();
    dl.cmds.extend_from_slice(&src.cmds);
    dl.measure = src.measure.clone();
    Arc::new(dl)
}

fn render_scene_with_fonts(
    name: &str,
    theme: [(&str, &str); 13],
    reg: Registry,
    build: impl FnOnce(&mut Ui) -> WidgetId,
) {
    let Some(mut off) = Offscreen::with_fonts(reg.clone()).map_err(|e| eprintln!("skipping {name}: {e}")).ok() else {
        return;
    };
    reset_theme();
    apply_theme(theme);
    let mut u = real_ui_with(reg);
    let root = build(&mut u);
    u.set_root(root);
    let dl = build_arc(&mut u, 1000.0, 700.0);
    assert!(!dl.cmds.is_empty(), "{name}: empty display list");
    let bg = color(T::Bg);
    let img = off.render(&dl, bg, 1000.0, 700.0, 2.0, 1.0).unwrap();
    assert_eq!((img.width, img.height), (2000, 1400));
    let png = img.to_png().unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");

    if let Ok(dir) = std::env::var("CAUTION_SHOT_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{name}.png"));
        std::fs::write(&path, &png).unwrap();
        eprintln!("wrote {} ({} bytes, {} cmds)", path.display(), png.len(), dl.cmds.len());
    }
    reset_theme();
}

fn render_scene(name: &str, theme: [(&str, &str); 13], build: impl FnOnce(&mut Ui) -> WidgetId) {
    render_scene_with_fonts(name, theme, Registry::new(), build);
}

#[test]
fn offscreen_sb_termgrid() {
    render_scene("sb-termgrid", MIDNIGHT, |u| {
        let root = u.create(Dock::new());
        let hdr = header(u, "caution parity - terminal grid", 52.0, 16.0);
        let fill_p = u.create_with(Panel::new(), core_with(|c| c.dock = DockSide::Fill));
        let card = u.create_with(
            Panel { border_color: Some(tok(T::EdgeSoft)), border_width: 1.0, radius: corner_radius(10.0), ..Panel::new() },
            core_with(|c| {
                c.anchors = Some(Anchors { left: Some(16.0), top: Some(12.0), right: Some(16.0), bottom: Some(16.0), ..Default::default() });
            }),
        );
        let mut tg = TermGrid::new();
        tg.fg = hex("#e8eaf0");
        tg.bg = hex("#0f1115");
        let run = |x: i32, text: &str| TermRun { x, text: Arc::from(text), ..Default::default() };
        let under = |x: i32, t: &str, st: UnderStyle| TermRun { under: true, under_style: st, ..run(x, t) };
        tg.set_line(0, vec![TermRun { fg: Some(hex("#4f8cff")), bold: true, ..run(0, "$ ") }, run(2, "go test ./internal/auth/...")]);
        tg.set_line(1, vec![TermRun { fg: Some(hex("#22c55e")), ..run(0, "ok  ") }, run(4, "example.com/internal/auth  0.412s")]);
        tg.set_line(2, vec![
            TermRun { fg: Some(hex("#ef4444")), bold: true, ..run(0, "FAIL") },
            TermRun { under_color: Some(hex("#ef4444")), ..under(5, "TestSafeRedirect", UnderStyle::Curly) },
        ]);
        tg.set_line(3, vec![
            TermRun { bold: true, ..run(0, "bold") },
            TermRun { italic: true, ..run(5, "italic") },
            TermRun { faint: true, ..run(12, "faint") },
            TermRun { strike: true, ..run(18, "strike") },
        ]);
        tg.set_line(4, vec![
            TermRun { fg: Some(hex("#16181d")), bg: Some(hex("#e8eaf0")), ..run(0, " inverse ") },
            under(10, "double", UnderStyle::Double),
            under(17, "dotted", UnderStyle::Dotted),
            under(24, "dashed", UnderStyle::Dashed),
        ]);
        tg.set_line(5, vec![TermRun { fg: Some(hex("#f59e0b")), ..run(0, "wide: 漢字 ✓ → λ") }]);
        tg.set_line(6, vec![TermRun { fg: Some(hex("#4f8cff")), bold: true, ..run(0, "$ ") }]);
        tg.caret = TermCursor { x: 2, y: 6, visible: true, shape: Arc::from("block"), ..Default::default() };
        let tgw = u.create_with(tg, core_with(|c| c.anchors = Some(Anchors::fill(0.0))));
        u.add(card, tgw);
        u.add(fill_p, card);
        u.add(root, hdr);
        u.add(root, fill_p);
        root
    });
}

#[test]
fn offscreen_richtext_midnight() {
    render_scene("richtext-midnight", MIDNIGHT, |u| {
        let root = u.create(Dock::new());
        let hdr = header(u, "Rich text - one block, many faces", 40.0, 14.0);
        let fill_p = u.create_with(Panel::new(), core_with(|c| c.dock = DockSide::Fill));
        let sp = |t: &str| Span { text: t.into(), ..Default::default() };
        let mut rt = RichText::new(font(14.0, 400), None).with_spans(vec![
            sp("Plain, "),
            Span { bold: true, ..sp("bold") },
            sp(", "),
            Span { italic: true, ..sp("italic") },
            sp(" and "),
            Span { mono: true, bg: Some(tok(T::PanelInset)), ..sp("mono") },
            sp(" share one line, then a "),
            Span { color: Some(tok(T::Accent)), action: "go".into(), ..sp("clickable") },
            sp(" span and a strad"),
            Span { bold: true, color: Some(tok(T::Accent)), ..sp("dled word") },
            sp(".\nA second paragraph keeps the "),
            Span { bold: true, mono: true, bg: Some(tok(T::EdgeSoft)), ..sp("base line height") },
            sp(" when faces mix, and dims "),
            Span { italic: true, color: Some(tok(T::InkDim)), ..sp("this run") },
            sp(".\nItalic combines: "),
            Span { bold: true, italic: true, ..sp("bold italic") },
            sp(", "),
            Span { mono: true, italic: true, ..sp("mono italic") },
            sp(", "),
            Span { bold: true, mono: true, italic: true, ..sp("bold mono italic") },
            sp("."),
        ]);
        rt.selectable = true;
        let rtw = u.create_with(
            rt,
            core_with(|c| c.anchors = Some(Anchors { left: Some(16.0), top: Some(16.0), right: Some(16.0), ..Default::default() })),
        );
        u.add(fill_p, rtw);
        u.add(root, hdr);
        u.add(root, fill_p);
        root
    });
}

#[test]
fn offscreen_text_midnight_and_light() {
    for (name, th) in [("text-midnight", MIDNIGHT), ("text-light", LIGHT)] {
        render_scene(name, th, |u| {
            let root = u.create(Dock::new());
            let hdr = header(u, "Text - one engine, two terminals, every script", 40.0, 14.0);
            let fill_p = u.create_with(Panel::new(), core_with(|c| c.dock = DockSide::Fill));
            let mut st = Stack::new(Axis::V);
            st.spacing = 10.0;
            st.align = Align::Stretch;
            let list = u.create_with(
                st,
                core_with(|c| c.anchors = Some(Anchors { left: Some(16.0), top: Some(14.0), right: Some(16.0), ..Default::default() })),
            );
            let title = u.create(Label::new("Itemization & bidi", font(15.0, 600), None));
            u.add(list, title);
            let rows = [
                ("latin", "The quick brown fox jumps over the lazy dog - 0123456789"),
                ("greek + cyrillic + latin", "alpha αβγδε · кириллица работает · back to latin"),
                ("hebrew embedded in latin (rtl run reverses)", "order: abc אבגדה def - width still adds up"),
                ("arabic embedded in latin (rtl + joining)", "total: مرحبا بالعالم end"),
                ("mixed weights", "regular - medium - bold share one baseline"),
                ("mono digits", "0123456789 |ml. == != <- -> 0xFF"),
                ("emoji fallback (noto emoji outlines, tinted like text)", "status: ✅ done · ⚠ warn · 🚀 ship · 😀"),
            ];
            for (t, body) in rows {
                let row = u.create_with(
                    Panel { bg: Some(tok(T::PanelAlt)), radius: corner_radius(8.0), border_color: Some(tok(T::EdgeSoft)), border_width: 1.0, ..Panel::new() },
                    core_with(|c| c.height = Some(52.0)),
                );
                let l1 = u.create_with(
                    Label::new(t, font(11.0, 400), Some(tok(T::InkFaint))),
                    core_with(|c| c.anchors = Some(Anchors { left: Some(12.0), top: Some(7.0), ..Default::default() })),
                );
                let l2 = u.create_with(
                    Label::new(body, font(14.0, 400), None),
                    core_with(|c| c.anchors = Some(Anchors { left: Some(12.0), bottom: Some(8.0), ..Default::default() })),
                );
                u.add(row, l1);
                u.add(row, l2);
                u.add(list, row);
            }
            u.add(fill_p, list);
            u.add(root, hdr);
            u.add(root, fill_p);
            root
        });
    }
}

#[test]
fn offscreen_sb_overlay() {
    render_scene("sb-overlay", MIDNIGHT, |u| {
        let root = u.create(Dock::new());
        let hdr = header(u, "caution parity - veil and dialog", 52.0, 16.0);
        let fill_p = u.create_with(Panel::new(), core_with(|c| c.dock = DockSide::Fill));

        let mut pg = Stack::new(Axis::V);
        pg.spacing = 10.0;
        pg.align = Align::Stretch;
        let page = u.create_with(
            pg,
            core_with(|c| c.anchors = Some(Anchors { left: Some(24.0), top: Some(20.0), right: Some(348.0), ..Default::default() })),
        );
        for i in 0..8 {
            let p = u.create_with(
                Panel { bg: Some(tok(T::Panel)), radius: corner_radius(8.0), ..Panel::new() },
                core_with(|c| c.height = Some(40.0)),
            );
            let l = u.create_with(
                Label::new(format!("session {}  ·  working", i + 1), font(13.0, 400), None),
                core_with(|c| c.anchors = Some(Anchors { left: Some(12.0), center_y: Some(0.0), ..Default::default() })),
            );
            u.add(p, l);
            u.add(page, p);
        }

        let veiled = u.create_with(
            Panel { bg: Some(tok(T::Panel)), radius: corner_radius(10.0), border_color: Some(tok(T::EdgeSoft)), border_width: 1.0, ..Panel::new() },
            core_with(|c| {
                c.width = Some(300.0);
                c.height = Some(120.0);
                c.anchors = Some(Anchors { right: Some(24.0), top: Some(20.0), ..Default::default() });
            }),
        );
        let vl = u.create_with(
            Label::new("under a Veil", font(15.0, 600), None),
            core_with(|c| c.anchors = Some(Anchors { left: Some(14.0), top: Some(14.0), ..Default::default() })),
        );
        let vb = u.create_with(
            Button::new("Hidden"),
            core_with(|c| c.anchors = Some(Anchors { left: Some(14.0), bottom: Some(14.0), ..Default::default() })),
        );
        let veil = u.create_with(Veil::new(), core_with(|c| c.anchors = Some(Anchors::fill(0.0))));
        u.add(veiled, vl);
        u.add(veiled, vb);
        u.add(veiled, veil);

        let mut d = Dialog::new();
        d.title = Arc::from("New session");
        d.card_w = 440.0;
        d.card_h = 340.0;
        let dlg = u.create_with(d, core_with(|c| c.anchors = Some(Anchors::fill(0.0))));
        let mut dbody = Stack::new(Axis::V);
        dbody.spacing = 10.0;
        let dstack = u.create_with(
            dbody,
            core_with(|c| c.anchors = Some(Anchors { left: Some(16.0), top: Some(12.0), right: Some(16.0), ..Default::default() })),
        );
        let l_folder = u.create(Label::new("Folder", font(13.0, 400), Some(tok(T::InkDim))));
        let mut tf = TextField::new();
        tf.value = "~/src/heart-of-gold".into();
        let tfw = u.create_with(tf, core_with(|c| c.width = Some(380.0)));
        let l_prompt = u.create(Label::new("Prompt", font(13.0, 400), Some(tok(T::InkDim))));
        let mut ta = TextArea::new();
        ta.field.value = "Fix the redirect so only paths on our own host are allowed.".into();
        ta.rows = 3;
        let taw = u.create(ta);
        let mut cb = Checkbox::new("Start in a new worktree");
        cb.checked = true;
        let cbw = u.create(cb);
        let mut btns = Stack::new(Axis::H);
        btns.spacing = 8.0;
        let btn_row = u.create(btns);
        let mut b_start = Button::new("Start");
        b_start.primary = true;
        let b_start_w = u.create_with(b_start, core_with(|c| c.width = Some(96.0)));
        let b_cancel_w = u.create_with(Button::new("Cancel"), core_with(|c| c.width = Some(96.0)));
        u.add(btn_row, b_start_w);
        u.add(btn_row, b_cancel_w);
        for k in [l_folder, tfw, l_prompt, taw, cbw, btn_row] {
            u.add(dstack, k);
        }
        u.add(dlg, dstack);

        u.add(fill_p, page);
        u.add(fill_p, veiled);
        u.add(fill_p, dlg);
        u.add(root, hdr);
        u.add(root, fill_p);
        root
    });
}

#[test]
fn offscreen_fonts_midnight() {
    const ESTEDAD_VF: &[u8] = include_bytes!("../../caution-text/testdata/Estedad-VF.ttf");
    const GO_SMALLCAPS: &[u8] = include_bytes!("../../caution-text/testdata/Go-Smallcaps.ttf");

    let reg = Registry::new();
    reg.add("Sweep", parse_font(ESTEDAD_VF.to_vec()).unwrap());
    reg.add("Caps", parse_font(GO_SMALLCAPS.to_vec()).unwrap());
    reg.set_defaults("Sweep", "", &[] as &[&str]);

    render_scene_with_fonts("fonts-midnight", MIDNIGHT, reg, |u| {
        let root = u.create(Dock::new());
        let hdr = header(u, "Fonts - app families, variable weights, fallbacks", 40.0, 14.0);
        let fill_p = u.create_with(Panel::new(), core_with(|c| c.dock = DockSide::Fill));
        let mut list_st = Stack::new(Axis::V);
        list_st.spacing = 10.0;
        list_st.align = Align::Stretch;
        let list = u.create_with(
            list_st,
            core_with(|c| c.anchors = Some(Anchors { left: Some(16.0), top: Some(14.0), right: Some(16.0), ..Default::default() })),
        );
        let title = u.create(Label::new("App fonts - the same files shape and rasterize in both terminals", font(15.0, 600), None));
        u.add(list, title);

        let make_row = |u: &mut Ui, t: &str, body: WidgetId| {
            let p = u.create_with(
                Panel { bg: Some(tok(T::PanelAlt)), radius: corner_radius(8.0), border_color: Some(tok(T::EdgeSoft)), border_width: 1.0, ..Panel::new() },
                core_with(|c| c.height = Some(56.0)),
            );
            let l = u.create_with(
                Label::new(t, font(11.0, 400), Some(tok(T::InkFaint))),
                core_with(|c| c.anchors = Some(Anchors { left: Some(12.0), top: Some(7.0), ..Default::default() })),
            );
            u.core_mut(body).unwrap().anchors = Some(Anchors { left: Some(12.0), bottom: Some(8.0), ..Default::default() });
            u.add(p, l);
            u.add(p, body);
            p
        };

        let mut sweep_st = Stack::new(Axis::H);
        sweep_st.spacing = 14.0;
        let sweep = u.create(sweep_st);
        for w in (100..=900).step_by(100) {
            let lw = u.create(Label::new("Weight", font(18.0, w), None));
            u.add(sweep, lw);
        }
        let r1 = make_row(u, "one variable file across its weight axis, session default family", sweep);

        let mut h2_st = Stack::new(Axis::H);
        h2_st.spacing = 14.0;
        let h2 = u.create(h2_st);
        let caps_l = u.create(Label::new("Small capitals at fourteen", new_font(14.0, FontOpts { family: Arc::from("Caps"), ..Default::default() }), None));
        let miss_l = u.create(Label::new("unknown family draws with the Go face", new_font(14.0, FontOpts { family: Arc::from("Missing"), ..Default::default() }), None));
        u.add(h2, caps_l);
        u.add(h2, miss_l);
        let r2 = make_row(u, "per-node family: static small caps from a data: URI, then a family nobody registered", h2);

        let mut h3_st = Stack::new(Axis::H);
        h3_st.spacing = 14.0;
        let h3 = u.create(h3_st);
        let fb_l = u.create(Label::new("latin αβγδ greek ✅ emoji", font(14.0, 400), None));
        let mo_l = u.create(Label::new("0123 |ml. mono", new_font(14.0, FontOpts { mono: true, ..Default::default() }), None));
        u.add(h3, fb_l);
        u.add(h3, mo_l);
        let r3 = make_row(u, "runes the app face lacks fall back per rune, mono keeps its own default", h3);

        let sp = |t: &str| Span { text: t.into(), ..Default::default() };
        let rt = RichText::new(font(14.0, 400), None).with_spans(vec![
            sp("block family, "),
            Span { bold: true, ..sp("bold at 700") },
            sp(", "),
            Span { font: "Caps".into(), ..sp("caps span") },
            sp(", "),
            Span { mono: true, ..sp("mono span") },
            sp(" and "),
            Span { italic: true, ..sp("italic with no italic file") },
        ]);
        let rtw = u.create_with(rt, core_with(|c| c.width = Some(900.0)));
        let r4 = make_row(u, "rich text: spans name their own family and inherit the block's", rtw);

        for r in [r1, r2, r3, r4] {
            u.add(list, r);
        }
        u.add(fill_p, list);
        u.add(root, hdr);
        u.add(root, fill_p);
        root
    });
}

#[test]
fn offscreen_table_midnight_and_light() {
    let firsts = ["Ada", "Grace", "Alan", "Edsger", "Barbara", "Donald", "Ken", "Dennis", "Bjarne", "Guido", "Linus", "Margaret"];
    let lasts = ["Lovelace", "Hopper", "Turing", "Dijkstra", "Liskov", "Knuth", "Thompson", "Ritchie", "Stroustrup", "Rossum", "Torvalds", "Hamilton"];
    let roles = ["Engineer", "Designer", "Manager", "Analyst", "Support", "Ops"];
    let rows: Vec<Vec<Arc<str>>> = (0..200)
        .map(|i| {
            let f = firsts[i % firsts.len()];
            let l = lasts[(i / firsts.len()) % lasts.len()];
            vec![
                Arc::from(format!("E{:05}", i + 1)),
                Arc::from(format!("{f} {l}")),
                Arc::from(format!("{}.{}{}@example.com", f.to_lowercase(), l.to_lowercase(), i)),
                Arc::from(roles[(i * 7) % roles.len()]),
                Arc::from(format!("0.{}", (i * 7) % 10)),
                Arc::from(if i % 3 == 0 { "true" } else { "false" }),
                Arc::from("View"),
            ]
        })
        .collect();

    for (name, th) in [("table-midnight", MIDNIGHT), ("table-light", LIGHT)] {
        let rows = rows.clone();
        render_scene(name, th, |u| {
            let root = u.create(Dock::new());
            let hdr = header(u, "Employees - 200 rows, virtualized", 40.0, 14.0);
            let fill_p = u.create_with(Panel::new(), core_with(|c| c.dock = DockSide::Fill));
            let mut tv = TableView::new();
            tv.set_columns(vec![
                TableColumn { key: Arc::from("id"), title: Arc::from("ID"), width: 90.0, ..Default::default() },
                TableColumn { key: Arc::from("name"), title: Arc::from("Name"), weight: 1.0, ..Default::default() },
                TableColumn { key: Arc::from("email"), title: Arc::from("Email"), weight: 1.6, ..Default::default() },
                TableColumn { key: Arc::from("role"), title: Arc::from("Role"), width: 110.0, ..Default::default() },
                TableColumn { key: Arc::from("load"), title: Arc::from("Load"), width: 120.0, kind: CellKind::Progress, ..Default::default() },
                TableColumn { key: Arc::from("ok"), title: Arc::from("OK"), width: 50.0, kind: CellKind::Checkbox, ..Default::default() },
                TableColumn { key: Arc::from("act"), title: Arc::from(""), width: 90.0, kind: CellKind::Button, ..Default::default() },
            ]);
            tv.row_count = rows.len() as i32;
            tv.key_col = 0;
            tv.selected_key = Arc::from("E00007");
            let mut c = TableView::core();
            c.anchors = Some(Anchors { left: Some(16.0), top: Some(12.0), right: Some(16.0), bottom: Some(16.0), ..Default::default() });
            let tvw = u.create_with(tv, c);
            u.with::<TableView, _>(tvw, |t, cx| {
                t.apply_rows(cx, tvw, 0, rows, Vec::new(), true);
            });
            u.add(fill_p, tvw);
            u.add(root, hdr);
            u.add(root, fill_p);
            root
        });
    }
}

#[test]
fn offscreen_tree_midnight_and_light() {
    let flat_rows: Vec<(Vec<Arc<str>>, RowMeta)> = vec![
        (vec![Arc::from("src"), Arc::from("-")], RowMeta { key: Arc::from("src"), depth: 0, expandable: true, expanded: true }),
        (vec![Arc::from("ui"), Arc::from("12 files")], RowMeta { key: Arc::from("ui"), depth: 1, expandable: true, expanded: true }),
        (vec![Arc::from("widgets.go"), Arc::from("48 KB")], RowMeta { key: Arc::from("widgets"), depth: 2, expandable: false, expanded: false }),
        (vec![Arc::from("tableview.go"), Arc::from("31 KB")], RowMeta { key: Arc::from("table"), depth: 2, expandable: false, expanded: false }),
        (vec![Arc::from("proto"), Arc::from("4 files")], RowMeta { key: Arc::from("proto"), depth: 1, expandable: false, expanded: false }),
        (vec![Arc::from("gfx"), Arc::from("6 files")], RowMeta { key: Arc::from("gfx"), depth: 1, expandable: false, expanded: false }),
        (vec![Arc::from("docs"), Arc::from("-")], RowMeta { key: Arc::from("docs"), depth: 0, expandable: true, expanded: false }),
        (vec![Arc::from("TODO"), Arc::from("18 KB")], RowMeta { key: Arc::from("plan"), depth: 0, expandable: false, expanded: false }),
    ];

    for (name, th) in [("tree-midnight", MIDNIGHT), ("tree-light", LIGHT)] {
        let cells: Vec<Vec<Arc<str>>> = flat_rows.iter().map(|(r, _)| r.clone()).collect();
        let meta: Vec<RowMeta> = flat_rows.iter().map(|(_, m)| m.clone()).collect();
        render_scene(name, th, |u| {
            let root = u.create(Dock::new());
            let hdr = header(u, "Tree - indents, disclosures, keyed selection", 40.0, 14.0);
            let fill_p = u.create_with(Panel::new(), core_with(|c| c.dock = DockSide::Fill));
            let mut tv = TableView::new();
            tv.tree = true;
            tv.set_columns(vec![
                TableColumn { key: Arc::from("name"), title: Arc::from("Name"), weight: 1.0, ..Default::default() },
                TableColumn { key: Arc::from("info"), title: Arc::from("Info"), width: 160.0, ..Default::default() },
            ]);
            tv.row_count = cells.len() as i32;
            tv.selected_key = Arc::from("table");
            let mut c = TableView::core();
            c.anchors = Some(Anchors { left: Some(16.0), top: Some(12.0), right: Some(16.0), bottom: Some(16.0), ..Default::default() });
            let tvw = u.create_with(tv, c);
            u.with::<TableView, _>(tvw, |t, cx| {
                t.apply_rows(cx, tvw, 0, cells, meta, true);
            });
            u.add(fill_p, tvw);
            u.add(root, hdr);
            u.add(root, fill_p);
            root
        });
    }
}

#[test]
fn offscreen_damageprobe_parity_and_perf() {
    let Some(mut live) = Offscreen::new().map_err(|e| eprintln!("skipping damageprobe: {e}")).ok() else {
        return;
    };
    reset_theme();
    apply_theme(MIDNIGHT);

    let (w, h) = (700.0f32, 480.0f32);
    let mut u = real_ui_with(Registry::new());
    let root = u.create(Panel { bg: Some(tok(T::Bg)), ..Panel::new() });
    let under = u.create_with(
        Label::new("under the card, half covered", font(14.0, 400), None),
        core_with(|c| c.frame = Some(r(20.0, 20.0, 300.0, 20.0))),
    );
    let shadow = u.create_with(
        Panel {
            bg: Some(tok(T::PanelAlt)),
            radius: corner_radius(8.0),
            drop_shadow: Some(Shadow { blur: 18.0, color: gfx::with_alpha(gfx::BLACK, 0.5), dx: 0.0, dy: 4.0 }),
            ..Panel::new()
        },
        core_with(|c| c.frame = Some(r(150.0, 10.0, 200.0, 90.0))),
    );
    let edge = u.create_with(
        Label::new("straddling the edge of the card and beyond", font(13.0, 400), None),
        core_with(|c| c.frame = Some(r(160.0, 60.0, 400.0, 18.0))),
    );
    let slider = u.create_with(
        Panel { bg: Some(tok(T::Accent)), ..Panel::new() },
        core_with(|c| c.frame = Some(r(24.0, 22.0, 60.0, 16.0))),
    );
    let clip = u.create_with(
        Panel { bg: Some(tok(T::Panel)), ..Panel::new() },
        core_with(|c| {
            c.frame = Some(r(20.0, 130.0, 180.0, 60.0));
            c.clips = true;
        }),
    );
    let inner = u.create_with(
        Label::new("clipped text running off the right edge", font(13.0, 400), None),
        core_with(|c| c.frame = Some(r(8.0, 20.0, 400.0, 18.0))),
    );
    u.add(clip, inner);

    let fx = u.create_with(
        Panel { bg: Some(tok(T::Panel)), ..Panel::new() },
        core_with(|c| {
            c.frame = Some(r(230.0, 130.0, 200.0, 120.0));
            c.effect = Some(Effect {
                frag: Arc::from("vec4 effect(vec2 uv) { return src(uv) * vec4(1.0, 0.9, 0.8, 1.0); }"),
                uniforms: Default::default(),
                animate: false,
            });
        }),
    );
    let fx_label = u.create_with(
        Label::new("inside the effect layer", font(13.0, 400), None),
        core_with(|c| c.frame = Some(r(10.0, 10.0, 180.0, 18.0))),
    );
    u.add(fx, fx_label);

    for k in [under, shadow, edge, slider, clip, fx] {
        u.add(root, k);
    }
    let mut rows = Vec::new();
    for i in 0..24 {
        let row = u.create_with(
            Panel { bg: Some(tok(T::PanelAlt)), ..Panel::new() },
            core_with(|c| c.frame = Some(r(20.0, (270 + i * 8) as f32, 640.0, 7.0))),
        );
        u.add(root, row);
        rows.push(row);
    }
    u.set_root(root);

    let dl0 = build_arc(&mut u, w, h);
    let _ = live.render(&dl0, color(T::Bg), w, h, 2.0, 1.0).unwrap();

    type StepFn = Box<dyn FnOnce(&mut Ui)>;
    let steps: Vec<(&str, bool, StepFn)> = vec![
        ("nothing changed", false, Box::new(|_| {})),
        ("overlapped label text", false, Box::new(move |u| {
            u.with::<Label, _>(under, |l, _| l.text = Arc::from("under the card, TEXT CHANGED"));
            u.invalidate_widget(under);
        })),
        ("straddling edge text", false, Box::new(move |u| {
            u.with::<Label, _>(edge, |l, _| l.text = Arc::from("straddling the EDGE of the card and beyond"));
            u.invalidate_widget(edge);
        })),
        ("clipped label text", false, Box::new(move |u| {
            u.with::<Label, _>(inner, |l, _| l.text = Arc::from("clipped text RUNNING off the right edge"));
            u.invalidate_widget(inner);
        })),
        ("shadowed card moves", false, Box::new(move |u| {
            u.core_mut(shadow).unwrap().frame.as_mut().unwrap().x = 170.0;
            u.invalidate_widget(shadow);
        })),
        ("label inside effect layer", false, Box::new(move |u| {
            u.with::<Label, _>(fx_label, |l, _| l.text = Arc::from("inside the EFFECT layer"));
            u.invalidate_widget(fx_label);
        })),
        ("shadow blur grows", false, Box::new(move |u| {
            u.with::<Panel, _>(shadow, |p, _| p.drop_shadow.as_mut().unwrap().blur = 30.0);
            u.invalidate_widget(shadow);
        })),
        ("far row shifts", false, Box::new(move |u| {
            let r12 = rows[12];
            u.core_mut(r12).unwrap().frame.as_mut().unwrap().x += 3.0;
            u.invalidate_widget(r12);
        })),
        ("quad moves under text", false, Box::new(move |u| {
            u.core_mut(slider).unwrap().frame.as_mut().unwrap().x = 60.0;
            u.invalidate_widget(slider);
        })),
        ("drop shadow removed", false, Box::new(move |u| {
            u.with::<Panel, _>(shadow, |p, _| p.drop_shadow = None);
            u.invalidate_widget(shadow);
        })),
        ("one theme token", false, Box::new(|u| {
            apply_theme([("panelAlt", "#3a2030")]);
            u.invalidate_all();
        })),
        ("whole theme", true, Box::new(|u| {
            apply_theme([("bg", "#2a1020"), ("panel", "#3a2030"), ("panelAlt", "#452838"), ("ink", "#ffe8f0")]);
            u.invalidate_all();
        })),
    ];

    for (idx, (name, want_full, act)) in steps.into_iter().enumerate() {
        act(&mut u);
        let before = live.renderer.frames;
        let dl = build_arc(&mut u, w, h);
        let bg = color(T::Bg);
        let got = live.render(&dl, bg, w, h, 2.0, 1.0 + idx as f32 * 0.25).unwrap();
        let mut fresh_one = Offscreen::new().unwrap();
        let want = fresh_one.render(&dl, bg, w, h, 2.0, 1.0 + idx as f32 * 0.25).unwrap();
        assert_eq!(got.pix, want.pix, "damageprobe step {} ({name}) differed from full repaint", idx + 1);
        let did_damage = live.renderer.frames.damage > before.damage;
        assert_eq!(!did_damage, want_full, "damageprobe step {} ({name}) wrong path (want_full={want_full}, did_damage={did_damage})", idx + 1);
    }
    eprintln!("damageprobe: all 12 steps byte-identical; frames={:?}", live.renderer.frames);

    // Mini 1300-row GPU render bench (Go damageprobe bench, fewer iters in debug test).
    reset_theme();
    apply_theme(MIDNIGHT);
    let mut bu = real_ui_with(Registry::new());
    let broot = bu.create(Panel { bg: Some(tok(T::Bg)), ..Panel::new() });
    let mut first_lbl = None;
    let mut kids = Vec::new();
    for i in 0..1300 {
        let y = (20 + i * 5) as f32;
        let p = bu.create_with(
            Panel { bg: Some(tok(T::PanelAlt)), ..Panel::new() },
            core_with(|c| c.frame = Some(r(20.0, y, w - 40.0, 4.0))),
        );
        let l = bu.create_with(
            Label::new(format!("row {i} - static"), font(11.0, 400), None),
            core_with(|c| c.frame = Some(r(26.0, y - 4.0, 200.0, 14.0))),
        );
        bu.add(broot, p);
        bu.add(broot, l);
        kids.push(p);
        kids.push(l);
        first_lbl.get_or_insert(l);
    }
    bu.set_root(broot);
    let _ = build_arc(&mut bu, w, h);
    for &k in &kids {
        bu.core_mut(k).unwrap().frame.as_mut().unwrap().y += 3.0;
    }
    bu.invalidate_all();
    let far = build_arc(&mut bu, w, h);
    for &k in &kids {
        bu.core_mut(k).unwrap().frame.as_mut().unwrap().y -= 3.0;
    }
    bu.invalidate_all();
    let a = build_arc(&mut bu, w, h);
    let fl = first_lbl.unwrap();
    bu.with::<Label, _>(fl, |l, _| l.text = Arc::from("row 0 - PATCHED"));
    bu.invalidate_widget(fl);
    let near = build_arc(&mut bu, w, h);

    let mut r_off = Offscreen::new().unwrap();
    let bg = color(T::Bg);
    let _ = r_off.render(&a, bg, w, h, 2.0, 0.0).unwrap();
    let n = 20usize;
    let t0 = Instant::now();
    for i in 0..n {
        let dl = if i % 2 == 0 { &far } else { &a };
        let _ = r_off.render(dl, bg, w, h, 2.0, i as f32).unwrap();
    }
    let full_us = t0.elapsed().as_micros() as f64 / n as f64;
    let t1 = Instant::now();
    for i in 0..n {
        let dl = if i % 2 == 0 { &near } else { &a };
        let _ = r_off.render(dl, bg, w, h, 2.0, i as f32).unwrap();
    }
    let dmg_us = t1.elapsed().as_micros() as f64 / n as f64;
    eprintln!(
        "damageprobe gpu ({} cmds, debug+readback): whole={:.0}µs damage={:.0}µs ({:+.0}%), frames={:?}",
        a.cmds.len(),
        full_us,
        dmg_us,
        100.0 * (dmg_us / full_us - 1.0),
        r_off.renderer.frames
    );
    reset_theme();
}
