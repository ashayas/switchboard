//! caution `cmd/goldens/scenes.go` (v1.9.3), ported 1:1. Keep each builder line-for-line
//! comparable with the Go source. A deviation here shows up as pixel drift against
//! `baseline/goldens/*.png`, not as a port bug.

use caution::*;
use crate::util::base64;

fn a() -> A {
    A::default()
}

pub fn midnight() -> [(&'static str, &'static str); 13] {
    [
        ("bg", "#16181d"), ("ink", "#e8eaf0"), ("inkDim", "#9aa3b2"), ("inkFaint", "#6b7280"),
        ("panel", "#262b33"), ("panelAlt", "#20252c"), ("panelInset", "#1b1f26"),
        ("edge", "#3a4150"), ("edgeSoft", "#333a46"), ("titlebar", "#2e343e"),
        ("control", "#2e343e"), ("controlEdge", "#4a5262"), ("accent", "#4f8cff"),
    ]
}

pub fn light() -> [(&'static str, &'static str); 13] {
    [
        ("bg", "#eef0f4"), ("ink", "#1b1e24"), ("inkDim", "#5b6472"), ("inkFaint", "#8a93a2"),
        ("panel", "#ffffff"), ("panelAlt", "#f7f8fa"), ("panelInset", "#eceef2"),
        ("edge", "#d4d9e0"), ("edgeSoft", "#e2e6ec"), ("titlebar", "#e8ebef"),
        ("control", "#f1f2f5"), ("controlEdge", "#c6cdd7"), ("accent", "#2563eb"),
    ]
}

pub fn square_metrics() -> Vec<(&'static str, f64)> {
    vec![
        ("radius.control", 0.0),
        ("radius.popover", 0.0),
        ("radius.panel", 0.0),
        ("border.width", 2.0),
        ("control.height", 26.0),
        ("control.padX", 10.0),
        ("row.height", 22.0),
        ("table.headerHeight", 24.0),
        ("table.cellPadX", 8.0),
        ("checkbox.size", 14.0),
        ("slider.thumb", 6.0),
        ("slider.track", 2.0),
        ("dialog.titleHeight", 34.0),
        ("space.pad", 6.0),
        ("space.gap", 6.0),
    ]
}

/// Go `caution.MenuItem{Title: t, Key: k}`: no handler.
fn item(title: &str, key: &str) -> MenuItem {
    MenuItem { title: title.into(), key: key.into(), ..Default::default() }
}

pub fn controls_scene(s: &Session) -> Node {
    s.set_menu([
        Menu::new("File", vec![item("New Fixture", "n"), MenuItem::sep(), item("Export…", "shift+cmd+e")]),
        Menu::new("View", vec![item("Midnight", ""), item("Light", "")]),
    ]);
    let left = vstack().gap(14.0).anchor(A { left: px(16.0), top: px(14.0), right: px(16.0), ..a() }).kids([
        label("Controls").font_size(15.0).weight(600),
        hstack().gap(10.0).kids([
            button("Save").primary().w(96.0),
            button("Cancel").w(96.0),
            button("Apply").w(96.0),
        ]),
        checkbox("Enable telemetry", true),
        checkbox("Auto-update", false),
        radio(["Small", "Medium", "Large"], 1),
        tab_bar(["General", "Advanced", "About"], 0),
        select(["Midnight", "Violet", "Light"], 0).w(200.0),
        slider(0.0, 100.0, 40.0).w(300.0),
        progress(0.65).w(300.0),
        text_field("hello, golden frames").w(300.0),
        textarea("line one\nline two\nline three").rows(4),
    ]);
    let para = [
        "Server-driven UI: the terminal renders",
        "what the wire describes, and application",
        "code never touches the DOM.",
        "",
        "Every widget in this frame exists twice -",
        "once in WebGL, once natively - and this",
        "scene is the proof they agree.",
    ]
    .join("\n");
    let right = vstack().gap(12.0).anchor(A { left: px(16.0), top: px(14.0), right: px(16.0), ..a() }).kids([
        label("Text").font_size(15.0).weight(600),
        label(para).wrap().color("$inkDim"),
        label("mono 0123456789 => != <-").mono().font_size(13.0),
        label("faint footnote, 12px").color("$inkFaint").font_size(12.0),
        panel().w(320.0).h(64.0).bg("$panelAlt").radius(10.0).border("$edge", 1.0).shadow(14.0, 0.0, 4.0, "#00000055"),
    ]);
    dock_panel().kids([
        panel().dock(Dock::Top).h(52.0).bg("$panelAlt").kids([label("caution golden fixtures - controls")
            .font_size(16.0)
            .weight(600)
            .anchor(A { left: px(18.0), center_y: px(0.0), ..a() })]),
        panel().dock(Dock::Fill).kids([
            panel()
                .w(440.0)
                .bg("$panel")
                .radius(10.0)
                .border("$edgeSoft", 1.0)
                .anchor(A { left: px(16.0), top: px(12.0), bottom: px(16.0), ..a() })
                .kids([left]),
            panel()
                .bg("$panelInset")
                .radius(10.0)
                .border("$edgeSoft", 1.0)
                .anchor(A { left: px(472.0), top: px(12.0), right: px(16.0), bottom: px(16.0), ..a() })
                .kids([right]),
        ]),
    ])
}

struct Employee {
    id: String,
    name: String,
    email: String,
    role: String,
}

fn make_employees(n: usize) -> Vec<Employee> {
    let firsts = ["Ada", "Grace", "Alan", "Edsger", "Barbara", "Donald", "Ken", "Dennis", "Bjarne", "Guido", "Linus", "Margaret"];
    let lasts = ["Lovelace", "Hopper", "Turing", "Dijkstra", "Liskov", "Knuth", "Thompson", "Ritchie", "Stroustrup", "Rossum", "Torvalds", "Hamilton"];
    let roles = ["Engineer", "Designer", "Manager", "Analyst", "Support", "Ops"];
    (0..n)
        .map(|i| {
            let f = firsts[i % firsts.len()];
            let l = lasts[(i / firsts.len()) % lasts.len()];
            Employee {
                id: format!("E{:05}", i + 1),
                name: format!("{f} {l}"),
                email: format!("{}.{}{}@example.com", f.to_lowercase(), l.to_lowercase(), i),
                role: roles[(i * 7) % roles.len()].to_string(),
            }
        })
        .collect()
}

fn bool_str(b: bool) -> String {
    if b { "true" } else { "false" }.to_string()
}

pub fn table_scene(_: &Session) -> Node {
    let emps = make_employees(200);
    let n = emps.len() as i32;
    let tbl = table(
        [
            Col::new("id", "ID").width(90.0),
            Col::new("name", "Name").weight(1.0),
            Col::new("email", "Email").weight(1.6),
            Col::new("role", "Role").width(110.0),
            Col::new("load", "Load").width(120.0).kind(ColKind::Progress),
            Col::new("ok", "OK").width(50.0).kind(ColKind::Checkbox),
            Col::new("act", "").width(90.0).kind(ColKind::Button),
        ],
        n,
    )
    .row_key(0)
    .set_selected_key("E00007")
    .rows_func(move |start, end| {
        let mut out = Vec::with_capacity((end - start + 1).max(0) as usize);
        let mut i = start;
        while i <= end && (i as usize) < emps.len() {
            let e = &emps[i as usize];
            out.push(vec![
                e.id.clone(),
                e.name.clone(),
                e.email.clone(),
                e.role.clone(),
                format!("0.{}", (i * 7) % 10),
                bool_str(i % 3 == 0),
                "View".to_string(),
            ]);
            i += 1;
        }
        out
    })
    .anchor(A { left: px(16.0), top: px(12.0), right: px(16.0), bottom: px(16.0), ..a() });
    dock_panel().kids([
        panel().dock(Dock::Top).h(40.0).bg("$panelAlt").kids([label("Employees - 200 rows, virtualized")
            .font_size(14.0)
            .weight(600)
            .anchor(A { left: px(18.0), center_y: px(0.0), ..a() })]),
        panel().dock(Dock::Fill).kids([tbl]),
    ])
}

fn ti(key: &str, cells: [&str; 2], kids: Vec<TreeItem>) -> TreeItem {
    TreeItem { key: key.into(), cells: cells.iter().map(|s| s.to_string()).collect(), kids }
}

pub fn tree_scene(_: &Session) -> Node {
    let items = vec![
        ti("src", ["src", "-"], vec![
            ti("ui", ["ui", "12 files"], vec![
                ti("widgets", ["widgets.go", "48 KB"], vec![]),
                ti("table", ["tableview.go", "31 KB"], vec![]),
            ]),
            ti("proto", ["proto", "4 files"], vec![]),
            ti("gfx", ["gfx", "6 files"], vec![]),
        ]),
        ti("docs", ["docs", "-"], vec![ti("design", ["README.md", "60 KB"], vec![])]),
        ti("plan", ["TODO", "18 KB"], vec![]),
    ];
    let t = tree([Col::new("name", "Name").weight(1.0), Col::new("info", "Info").width(160.0)], items)
        .expand(["src", "ui"])
        .set_selected_key("table")
        .anchor(A { left: px(16.0), top: px(12.0), right: px(16.0), bottom: px(16.0), ..a() });
    dock_panel().kids([
        panel().dock(Dock::Top).h(40.0).bg("$panelAlt").kids([label("Tree - indents, disclosures, keyed selection")
            .font_size(14.0)
            .weight(600)
            .anchor(A { left: px(18.0), center_y: px(0.0), ..a() })]),
        panel().dock(Dock::Fill).kids([t]),
    ])
}

pub fn layout_scene(_: &Session) -> Node {
    let list = vstack()
        .gap(8.0)
        .align(Align::Stretch)
        .anchor(A { left: px(12.0), top: px(12.0), right: px(12.0), ..a() });
    for i in 1..=18 {
        list.add(panel().h(44.0).bg("$panelAlt").radius(8.0).border("$edgeSoft", 1.0).kids([
            label(format!("Row {i:02}")).weight(500).anchor(A { left: px(12.0), center_y: px(0.0), ..a() }),
            label("scrollable")
                .font_size(12.0)
                .color("$inkFaint")
                .anchor(A { right: px(12.0), center_y: px(0.0), ..a() }),
        ]));
    }
    let form = grid([GridCol::fixed(110.0), GridCol::fill(1.0)])
        .col_gap(12.0)
        .row_gap(12.0)
        .anchor(A { left: px(16.0), top: px(16.0), right: px(16.0), ..a() })
        .kids([
            label("Name").color("$inkDim"),
            text_field("Ada Lovelace"),
            label("Email").color("$inkDim"),
            text_field("ada@example.com"),
            label("Role").color("$inkDim"),
            select(["Engineer", "Designer", "Manager"], 0),
            label("Notes").color("$inkDim"),
            textarea("Keeps the machines honest.\nPrefers punched cards.").rows(3),
        ]);
    let right = dock_panel().kids([
        panel().dock(Dock::Top).h(48.0).bg("$panelAlt").kids([
            button("New").w(84.0).anchor(A { left: px(12.0), center_y: px(0.0), ..a() }),
            button("Duplicate").w(104.0).anchor(A { left: px(104.0), center_y: px(0.0), ..a() }),
            button("Archive").w(96.0).anchor(A { left: px(216.0), center_y: px(0.0), ..a() }),
        ]),
        panel().dock(Dock::Bottom).h(32.0).bg("$titlebar").kids([label("ready · golden layout fixture")
            .font_size(12.0)
            .color("$inkDim")
            .anchor(A { left: px(12.0), center_y: px(0.0), ..a() })]),
        panel().dock(Dock::Fill).kids([form]),
    ]);
    hsplit().split_pos(340.0).kids([
        panel().bg("$panelInset").kids([scroll()
            .anchor(A { left: px(0.0), top: px(0.0), right: px(0.0), bottom: px(0.0), ..a() })
            .kids([list])]),
        right,
    ])
}

pub fn text_scene(_: &Session) -> Node {
    let row = |title: &str, body: &str| {
        panel().h(52.0).bg("$panelAlt").radius(8.0).border("$edgeSoft", 1.0).kids([
            label(title).font_size(11.0).color("$inkFaint").anchor(A { left: px(12.0), top: px(7.0), ..a() }),
            label(body).font_size(14.0).anchor(A { left: px(12.0), bottom: px(8.0), ..a() }),
        ])
    };
    let list = vstack()
        .gap(10.0)
        .align(Align::Stretch)
        .anchor(A { left: px(16.0), top: px(14.0), right: px(16.0), ..a() })
        .kids([
            label("Itemization & bidi").font_size(15.0).weight(600),
            row("latin", "The quick brown fox jumps over the lazy dog - 0123456789"),
            row("greek + cyrillic + latin", "alpha αβγδε · кириллица работает · back to latin"),
            row("hebrew embedded in latin (rtl run reverses)", "order: abc אבגדה def - width still adds up"),
            row("arabic embedded in latin (rtl + joining)", "total: مرحبا بالعالم end"),
            row("mixed weights", "regular - medium - bold share one baseline"),
            row("mono digits", "0123456789 |ml. == != <- -> 0xFF"),
            row("emoji fallback (noto emoji outlines, tinted like text)", "status: ✅ done · ⚠ warn · 🚀 ship · 😀"),
        ]);
    dock_panel().kids([
        panel().dock(Dock::Top).h(40.0).bg("$panelAlt").kids([label("Text - one engine, two terminals, every script")
            .font_size(14.0)
            .weight(600)
            .anchor(A { left: px(18.0), center_y: px(0.0), ..a() })]),
        panel().dock(Dock::Fill).kids([list]),
    ])
}

pub fn rich_text_scene(_: &Session) -> Node {
    let body = rich_text([
        Span::new("Plain, "),
        Span::new("bold").bold(),
        Span::new(", "),
        Span::new("italic").italic(),
        Span::new(" and "),
        Span::new("mono").mono().bg("$panelInset"),
        Span::new(" share one line, then a "),
        Span::new("clickable").color("$accent").action("go"),
        Span::new(" span and a strad"),
        Span::new("dled word").bold().color("$accent"),
        Span::new(".\nA second paragraph keeps the "),
        Span::new("base line height").bold().mono().bg("$edgeSoft"),
        Span::new(" when faces mix, and dims "),
        Span::new("this run").italic().color("$inkDim"),
        Span::new(".\nItalic combines: "),
        Span::new("bold italic").bold().italic(),
        Span::new(", "),
        Span::new("mono italic").mono().italic(),
        Span::new(", "),
        Span::new("bold mono italic").bold().mono().italic(),
        Span::new("."),
    ])
    .font_size(14.0)
    .selectable()
    .anchor(A { left: px(16.0), top: px(16.0), right: px(16.0), ..a() });
    dock_panel().kids([
        panel().dock(Dock::Top).h(40.0).bg("$panelAlt").kids([label("Rich text - one block, many faces")
            .font_size(14.0)
            .weight(600)
            .anchor(A { left: px(18.0), center_y: px(0.0), ..a() })]),
        panel().dock(Dock::Fill).kids([body]),
    ])
}

pub fn metrics_scene(s: &Session) -> Node {
    s.set_menu([Menu::new("Metrics", vec![item("Square", "1"), MenuItem::sep(), item("Default", "0")])]);
    let emps = make_employees(40);
    let n = emps.len() as i32;
    let tbl = table(
        [
            Col::new("id", "ID").width(80.0),
            Col::new("name", "Name").weight(1.0),
            Col::new("load", "Load").width(110.0).kind(ColKind::Progress),
            Col::new("ok", "OK").width(50.0).kind(ColKind::Checkbox),
            Col::new("act", "").width(84.0).kind(ColKind::Button),
        ],
        n,
    )
    .row_key(0)
    .set_selected_key("E00003")
    .rows_func(move |start, end| {
        let mut out = Vec::with_capacity((end - start + 1).max(0) as usize);
        let mut i = start;
        while i <= end && (i as usize) < emps.len() {
            let e = &emps[i as usize];
            out.push(vec![e.id.clone(), e.name.clone(), format!("0.{}", (i * 7) % 10), bool_str(i % 3 == 0), "View".to_string()]);
            i += 1;
        }
        out
    })
    .anchor(A { left: px(16.0), top: px(12.0), right: px(16.0), bottom: px(16.0), ..a() });
    let controls = vstack().gap(14.0).anchor(A { left: px(16.0), top: px(14.0), right: px(16.0), ..a() }).kids([
        label("Square chrome").font_size(15.0).weight(600),
        hstack().gap(10.0).kids([
            button("Save").primary().w(96.0),
            button("Cancel").w(96.0),
            button("pill").radius(14.0).w(72.0).h(28.0),
        ]),
        checkbox("Sharp corners", true),
        checkbox("Chunky hairlines", false),
        radio(["Square", "Round"], 0),
        tab_bar(["One", "Two", "Three"], 1),
        select(["Square", "Default"], 0).w(180.0),
        slider(0.0, 100.0, 60.0).w(260.0),
        progress(0.4).w(260.0),
        text_field("no radius here").w(260.0),
        text_field("pill field").radius(16.0).w(260.0),
        textarea("first line\nsecond line").rows(3),
    ]);
    let dlg = dialog("Metric theming").card_size(340.0, 150.0).kids([
        label("radius.panel = 0, border.width = 2")
            .color("$inkDim")
            .anchor(A { left: px(20.0), top: px(14.0), right: px(20.0), ..a() }),
        button("OK").primary().anchor(A { right: px(16.0), bottom: px(14.0), ..a() }),
    ]);
    dock_panel().kids([
        panel().dock(Dock::Fill).kids([
            panel()
                .w(420.0)
                .bg("$panel")
                .radius(10.0)
                .border("$edgeSoft", 1.0)
                .anchor(A { left: px(16.0), top: px(12.0), bottom: px(16.0), ..a() })
                .kids([controls]),
            panel()
                .bg("$panelInset")
                .radius(10.0)
                .border("$edgeSoft", 1.0)
                .anchor(A { left: px(452.0), top: px(12.0), right: px(16.0), bottom: px(16.0), ..a() })
                .kids([tbl]),
        ]),
        dlg,
    ])
}

/// The two font files the Go fixture loads: Estedad-VF (OFL, from caution's
/// terminal/text/testdata) and Go Smallcaps (BSD, golang.org/x/image gofont).
/// Both are vendored, byte-identical, in caution-text/testdata.
const ESTEDAD_VF: &[u8] = include_bytes!("../../caution-text/testdata/Estedad-VF.ttf");
const GO_SMALLCAPS: &[u8] = include_bytes!("../../caution-text/testdata/Go-Smallcaps.ttf");

pub fn fonts_scene(s: &Session) -> Node {
    // Go: s.AddFont("Sweep", "/fonts/Estedad-VF.ttf") served by ServeAssets over HTTP. Native
    // mode has no HTTP, so hand over the same bytes. The shaped pixels are identical, but the
    // wire op differs (fonts/<sha256> URL).
    s.add_font_data("Sweep", [ESTEDAD_VF.to_vec()]);
    s.add_font("Caps", [format!("data:font/ttf;base64,{}", base64(GO_SMALLCAPS))]);
    s.set_fonts("Sweep", "", Vec::<String>::new());
    let row = |title: &str, body: Node| {
        panel().h(56.0).bg("$panelAlt").radius(8.0).border("$edgeSoft", 1.0).kids([
            label(title).font_size(11.0).color("$inkFaint").anchor(A { left: px(12.0), top: px(7.0), ..a() }),
            body.anchor(A { left: px(12.0), bottom: px(8.0), ..a() }),
        ])
    };
    let sweep = hstack().gap(14.0);
    for w in (100..=900).step_by(100) {
        sweep.kids([label("Weight").font_size(18.0).weight(w)]);
    }
    let list = vstack()
        .gap(10.0)
        .align(Align::Stretch)
        .anchor(A { left: px(16.0), top: px(14.0), right: px(16.0), ..a() })
        .kids([
            label("App fonts - the same files shape and rasterize in both terminals").font_size(15.0).weight(600),
            row("one variable file across its weight axis, session default family", sweep),
            row(
                "per-node family: static small caps from a data: URI, then a family nobody registered",
                hstack().gap(14.0).kids([
                    label("Small capitals at fourteen").font_size(14.0).font("Caps"),
                    label("unknown family draws with the Go face").font_size(14.0).font("Missing"),
                ]),
            ),
            row(
                "runes the app face lacks fall back per rune, mono keeps its own default",
                hstack().gap(14.0).kids([
                    label("latin αβγδ greek ✅ emoji").font_size(14.0),
                    label("0123 |ml. mono").font_size(14.0).mono(),
                ]),
            ),
            row(
                "rich text: spans name their own family and inherit the block's",
                rich_text([
                    Span::new("block family, "),
                    Span::new("bold at 700").bold(),
                    Span::new(", "),
                    Span::new("caps span").font("Caps"),
                    Span::new(", "),
                    Span::new("mono span").mono(),
                    Span::new(" and "),
                    Span::new("italic with no italic file").italic(),
                ])
                .font_size(14.0)
                .w(900.0),
            ),
        ]);
    dock_panel().kids([
        panel().dock(Dock::Top).h(40.0).bg("$panelAlt").kids([label("Fonts - app families, variable weights, fallbacks")
            .font_size(14.0)
            .weight(600)
            .anchor(A { left: px(18.0), center_y: px(0.0), ..a() })]),
        panel().dock(Dock::Fill).kids([list]),
    ])
}
