//! Ports of animation_test.go and motion_test.go. ShaderPane (ui-overlay) is
//! stood in for by a Panel with an animated `Effect`, which paints through the
//! same core layer path.

use caution_gfx::{self as gfx, CmdKind, DisplayList};

use crate::testutil::*;
use crate::ui::{Motion, Ui};
use crate::widget::{Core, Effect, WidgetId};
use crate::widgets::{Label, Panel};

fn lbl(u: &mut Ui, s: &str, frame: gfx::Rect) -> WidgetId {
    u.create_with(Label::new(s, gfx::new_font(13.0, Default::default()), None), Core { frame: Some(frame), ..Default::default() })
}

fn anim_scene(u: &mut Ui) -> (WidgetId, WidgetId) {
    let root = u.create(Panel::new());
    let pane = u.create_with(
        Panel::new(),
        Core {
            frame: Some(gfx::r(10.0, 10.0, 120.0, 90.0)),
            effect: Some(Effect {
                frag: "vec4 effect(vec2 uv) { return vec4(fract(u_time), uv, 1.0); }".into(),
                animate: true,
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    u.add(root, pane);
    let label = lbl(u, "tick 0", gfx::r(10.0, 200.0, 120.0, 18.0));
    u.add(root, label);
    (root, label)
}

fn build(u: &mut Ui, w: f32, h: f32) -> (bool, bool, usize, DisplayList) {
    let dl = u.build_frame(w, h);
    let mut copy = DisplayList::default();
    copy.cmds = dl.cmds.clone();
    copy.geom_animation = dl.geom_animation;
    (dl.wants_animation(), dl.geom_animation, count(&dl.cmds, CmdKind::LayerBegin), copy)
}

#[test]
fn spliced_animation() {
    let mut u = fake_ui();
    let (root, label) = anim_scene(&mut u);
    u.root = Some(root);
    assert!(build(&mut u, 400.0, 300.0).0, "the first frame must want animation");
    crate::bench::set_label(&mut u, label, "tick 1");
    let (wants, _, _, dl) = build(&mut u, 400.0, 300.0);
    assert!(u.reused() > 0, "nothing was spliced");
    assert!(wants, "a spliced animated pane stopped asking for frames");
    assert!(!gfx::plan_damage(&dl, gfx::r(0.0, 0.0, 400.0, 300.0)).rects.is_empty());
}

#[test]
fn clean_frame_animation() {
    let mut u = fake_ui();
    let (root, _) = anim_scene(&mut u);
    u.root = Some(root);
    build(&mut u, 400.0, 300.0);
    for i in 0..3 {
        assert!(build(&mut u, 400.0, 300.0).0, "quiet frame {} stopped asking for animation", i + 1);
    }
}

#[test]
fn static_scene() {
    let mut u = fake_ui();
    let root = u.create(Panel::new());
    let l = lbl(&mut u, "still", gfx::r(0.0, 0.0, 50.0, 13.0));
    u.add(root, l);
    u.root = Some(root);
    for i in 0..3 {
        assert!(!build(&mut u, 400.0, 300.0).0, "frame {} asked for animation", i + 1);
    }
}

/// Go `insertRow`: returns (wants_animation, geom_animation, layer begins).
fn insert_row(u: &mut Ui, no_fade: bool) -> (bool, bool, usize) {
    let root = u.create(Panel::new());
    let moved = u.create_with(Panel::new(), Core { frame: Some(gfx::r(0.0, 0.0, 100.0, 20.0)), ..Default::default() });
    let stack = u.create_with(crate::containers::Stack::vstack(), Core { no_fade, ..Default::default() });
    u.add(stack, moved);
    u.add(root, stack);
    u.root = Some(root);
    build(u, 400.0, 300.0);
    let row = u.create_with(Panel::new(), Core { frame: Some(gfx::r(0.0, 0.0, 100.0, 20.0)), ..Default::default() });
    u.insert_kid(stack, row, 0);
    u.note_structural();
    let (w, g, n, _) = build(u, 400.0, 300.0);
    (w, g, n)
}

#[test]
fn insert_motion() {
    let mut u = fake_ui();
    let (_, geom, layers) = insert_row(&mut u, false);
    assert!(layers > 0, "an inserted row did not fade");
    assert!(geom, "the row the insert pushed down did not slide");
}

#[test]
fn reduced_motion() {
    for (name, m, sys) in [("session reduced", Motion::Reduced, false), ("system reduced", Motion::System, true)] {
        let mut u = fake_ui();
        u.set_motion(m);
        u.set_system_reduced_motion(sys);
        let (wants, geom, layers) = insert_row(&mut u, false);
        assert_eq!(layers, 0, "{name}: inserted row faded");
        assert!(!geom && !wants, "{name}: the frame still animates");
    }
}

#[test]
fn motion_override() {
    let mut u = fake_ui();
    u.set_motion(Motion::Full);
    u.set_system_reduced_motion(true);
    assert!(insert_row(&mut u, false).2 > 0, "MotionFull did not override the OS preference");
}

#[test]
fn no_fade() {
    let mut u = fake_ui();
    let (_, geom, layers) = insert_row(&mut u, true);
    assert_eq!(layers, 0, "a row inserted under NoFade faded");
    assert!(geom, "NoFade should not stop the reflow slide");
}

#[test]
fn reduced_theme() {
    crate::theme::reset_theme();
    let mut u = fake_ui();
    u.set_motion(Motion::Reduced);
    u.animate_theme([("accent", "#ff0000")]);
    assert_eq!(crate::theme::color(crate::T::Accent), gfx::hex("#ff0000"));
    assert!(u.tween.is_none());
    crate::theme::reset_theme();
}
