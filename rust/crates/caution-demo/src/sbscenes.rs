//! `go/sbscenes/main.go` ported 1:1: Switchboard widgets the caution goldens don't cover.
//! Midnight theme, 1000x700, no menu bar. Baselines: `baseline/sbscenes/*.png`.

use caution::*;
use crate::util::{base64, png_rgba};

fn a() -> A {
    A::default()
}

fn fill() -> A {
    A { left: px(0.0), right: px(0.0), top: px(0.0), bottom: px(0.0), ..a() }
}

fn header(title: &str) -> Node {
    panel().dock(Dock::Top).h(52.0).bg("$panelAlt").kids([label(title)
        .font_size(16.0)
        .weight(600)
        .anchor(A { left: px(18.0), center_y: px(0.0), ..a() })])
}

/// Go `checker()`: 64x48 gradient + 8px checker as a PNG data: URI. The PNG bytes differ from
/// Go's (stored vs deflated), but the decoded pixels are identical.
fn checker() -> String {
    let (w, h) = (64usize, 48usize);
    let mut px_ = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let mut b = 160u8;
            if (x / 8 + y / 8) % 2 == 0 {
                b = 60;
            }
            let i = (y * w + x) * 4;
            px_[i..i + 4].copy_from_slice(&[(x * 4) as u8, (y * 5) as u8, b, 255]);
        }
    }
    format!("data:image/png;base64,{}", base64(&png_rgba(w as u32, h as u32, &px_)))
}

pub fn chrome_scene(_: &Session) -> Node {
    let src = checker();
    let row = |name: &str, sub: &str| {
        panel().h(56.0).bg("$panel").radius(8.0).border("$edgeSoft", 1.0).kids([
            vstack().gap(4.0).anchor(A { left: px(14.0), center_y: px(0.0), ..a() }).kids([
                label(name).weight(600),
                label(sub).color("$inkDim").font_size(12.0),
            ]),
            glass().hover_fill("#ffffff10").anchor(fill()).tip(name),
            icon_button(Icon::TRASH, "Delete").anchor(A { right: px(10.0), center_y: px(0.0), ..a() }),
        ])
    };
    let left = vstack()
        .gap(10.0)
        .align(Align::Stretch)
        .anchor(A { left: px(16.0), top: px(14.0), right: px(16.0), ..a() })
        .kids([
            label("Rows").font_size(15.0).weight(600),
            row("fix-login-redirect", "heart-of-gold / fix-login-redirect"),
            row("billing-api", "milliways / payment-webhooks"),
            hstack().gap(8.0).align(Align::Start).kids([
                label("start").color("$inkDim"),
                button("Allow").primary(),
                button("Deny"),
            ]),
            hstack().gap(8.0).align(Align::End).kids([
                label("end").color("$inkDim").font_size(20.0),
                checkbox("Always", true),
                progress(0.37).w(120.0),
            ]),
            select(["Claude", "Codex", "Gemini"], 1).w(180.0),
        ]);
    let right = grid([GridCol::fixed(160.0), GridCol::fill(1.0)])
        .col_gap(12.0)
        .row_gap(12.0)
        .anchor(A { left: px(16.0), top: px(14.0), right: px(16.0), ..a() })
        .kids([
            label("Image 64x48").color("$inkDim"),
            image(src.clone()).w(64.0).h(48.0),
            label("FitContain 200x80").color("$inkDim"),
            panel().w(200.0).h(80.0).bg("$panelInset").border("$edge", 1.0).kids([image(src).fit(Fit::Contain).anchor(fill())]),
        ]);
    dock_panel().kids([
        header("caution parity - switchboard chrome"),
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

pub fn overlay_scene(_: &Session) -> Node {
    let page = vstack()
        .gap(10.0)
        .align(Align::Stretch)
        .anchor(A { left: px(24.0), top: px(20.0), right: px(24.0), ..a() });
    for i in 0..8 {
        page.add(panel().h(40.0).bg("$panel").radius(8.0).kids([label(format!("session {}  ·  working", i + 1))
            .anchor(A { left: px(12.0), center_y: px(0.0), ..a() })]));
    }
    let dlg = dialog("New session")
        .kids([vstack().gap(10.0).anchor(A { left: px(16.0), top: px(12.0), right: px(16.0), ..a() }).kids([
            label("Folder").color("$inkDim"),
            text_field("~/src/heart-of-gold").w(380.0),
            label("Prompt").color("$inkDim"),
            textarea("Fix the redirect so only paths on our own host are allowed.").rows(3),
            checkbox("Start in a new worktree", true),
            hstack().gap(8.0).kids([button("Start").primary().w(96.0), button("Cancel").w(96.0)]),
        ])])
        .card_size(440.0, 340.0);
    let veiled = panel()
        .w(300.0)
        .h(120.0)
        .bg("$panel")
        .radius(10.0)
        .border("$edgeSoft", 1.0)
        .anchor(A { right: px(24.0), top: px(20.0), ..a() })
        .kids([
            label("under a Veil").font_size(15.0).weight(600).anchor(A { left: px(14.0), top: px(14.0), ..a() }),
            button("Hidden").anchor(A { left: px(14.0), bottom: px(14.0), ..a() }),
            veil(),
        ]);
    page.anchor(A { left: px(24.0), top: px(20.0), right: px(348.0), ..a() });
    dock_panel().kids([header("caution parity - veil and dialog"), panel().dock(Dock::Fill).kids([page, veiled, dlg])])
}

const GRAD_FRAG: &str = "
vec4 effect(vec2 uv) {
  vec3 a = vec3(aR, aG, aB);
  vec3 b = vec3(bR, bG, bB);
  return vec4(mix(a, b, uv.x), 1.0);
}";

const STRIPE_FRAG: &str = "
vec4 effect(vec2 uv) {
  vec2 p = uv * u_res;
  float m = step(0.5, fract((p.x + p.y) / 16.0));
  return vec4(mix(vec3(0.15, 0.17, 0.22), vec3(0.31, 0.55, 1.0), m), 1.0);
}";

const VIGNETTE_FRAG: &str = "
vec4 effect(vec2 uv) {
  vec4 c = src(uv);
  float d = distance(uv, vec2(0.5));
  return vec4(c.rgb * (1.0 - vig * d * d * 2.0), c.a);
}";

const STILL_FRAG: &str = "vec4 effect(vec2 uv) { return src(uv); }";

pub fn fx_scene(_: &Session) -> Node {
    let boxed = |title: &str, n: Node| {
        vstack().gap(6.0).kids([
            label(title).color("$inkDim"),
            panel().w(420.0).h(160.0).radius(10.0).border("$edgeSoft", 1.0).kids([n.anchor(fill())]),
        ])
    };
    let card = || {
        panel().bg("$panel").kids([
            label("Effect over a panel").font_size(18.0).weight(600).anchor(A { left: px(16.0), top: px(16.0), ..a() }),
            button("Answer").primary().anchor(A { right: px(16.0), bottom: px(16.0), ..a() }),
        ])
    };
    let grad = FX::new(GRAD_FRAG)
        .uniform("aR", 0.31)
        .uniform("aG", 0.55)
        .uniform("aB", 1.0)
        .uniform("bR", 0.95)
        .uniform("bG", 0.35)
        .uniform("bB", 0.4);
    dock_panel().kids([
        header("caution parity - shaders and effects"),
        panel().dock(Dock::Fill).kids([grid([GridCol::fill(1.0), GridCol::fill(1.0)])
            .col_gap(16.0)
            .row_gap(16.0)
            .anchor(A { left: px(24.0), top: px(20.0), right: px(24.0), ..a() })
            .kids([
                boxed("Shader: uniform gradient", shader(grad)),
                boxed("Effect: passthrough", card().effect(FX::new(STILL_FRAG))),
                boxed("Shader: stripes", shader(FX::new(STRIPE_FRAG))),
                boxed("Effect: vignette", card().effect(FX::new(VIGNETTE_FRAG).uniform("vig", 1.2))),
            ])]),
    ])
}

fn run(x: i32, text: &str) -> TermRun {
    TermRun { x, text: text.into(), ..Default::default() }
}

pub fn term_scene(_: &Session) -> Node {
    let under = |x: i32, t: &str, st: UnderStyle| TermRun { under: true, under_style: Some(st), ..run(x, t) };
    let lines: Vec<(i32, Vec<TermRun>)> = vec![
        (0, vec![TermRun { fg: "#4f8cff".into(), bold: true, ..run(0, "$ ") }, run(2, "go test ./internal/auth/...")]),
        (1, vec![TermRun { fg: "#22c55e".into(), ..run(0, "ok  ") }, run(4, "example.com/internal/auth  0.412s")]),
        (
            2,
            vec![
                TermRun { fg: "#ef4444".into(), bold: true, ..run(0, "FAIL") },
                TermRun { under_color: "#ef4444".into(), ..under(5, "TestSafeRedirect", UnderStyle::Curly) },
            ],
        ),
        (
            3,
            vec![
                TermRun { bold: true, ..run(0, "bold") },
                TermRun { italic: true, ..run(5, "italic") },
                TermRun { faint: true, ..run(12, "faint") },
                TermRun { strike: true, ..run(18, "strike") },
            ],
        ),
        (
            4,
            vec![
                TermRun { fg: "#16181d".into(), bg: "#e8eaf0".into(), ..run(0, " inverse ") },
                under(10, "double", UnderStyle::Double),
                under(17, "dotted", UnderStyle::Dotted),
                under(24, "dashed", UnderStyle::Dashed),
            ],
        ),
        (5, vec![TermRun { fg: "#f59e0b".into(), ..run(0, "wide: 漢字 ✓ → λ") }]),
        (6, vec![TermRun { fg: "#4f8cff".into(), bold: true, ..run(0, "$ ") }]),
    ];
    let g = term_grid()
        .term_colors("#e8eaf0", "#0f1115")
        .set_term_lines(lines)
        .set_term_cursor(TermCursor { x: 2, y: 6, visible: true, shape: Some(CursorShape::Block), ..Default::default() });
    dock_panel().kids([
        header("caution parity - terminal grid"),
        panel().dock(Dock::Fill).kids([panel()
            .radius(10.0)
            .border("$edgeSoft", 1.0)
            .anchor(A { left: px(16.0), top: px(12.0), right: px(16.0), bottom: px(16.0), ..a() })
            .kids([g.anchor(fill())])]),
    ])
}

pub fn compact_scene(_: &Session) -> Node {
    dock_panel().kids([
        header("caution parity - compact metrics"),
        panel().dock(Dock::Fill).kids([vstack()
            .gap(10.0)
            .anchor(A { left: px(16.0), top: px(14.0), right: px(16.0), ..a() })
            .kids([
                hstack().gap(8.0).kids([button("Send").primary(), button("Cancel"), icon_button(Icon::TRASH, "Delete")]),
                checkbox("Ask first", true),
                radio(["Default", "Plan", "Auto"], 0),
                select(["Opus", "Sonnet"], 0).w(180.0),
                text_field("compact text field").w(300.0),
                textarea("compact\ntextarea").rows(2),
                progress(0.74).w(300.0),
                rich_text([Span::new("Rich ").bold(), Span::new("text ").color("$accent"), Span::new("mono").mono()]),
            ])]),
    ])
}
