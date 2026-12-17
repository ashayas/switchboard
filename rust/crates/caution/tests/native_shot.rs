//! End-to-end integration test for `caution::native::run` in headless 2× shot mode.

#![cfg(feature = "client")]

use caution::*;
use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

struct TempFile(std::path::PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn native_run_headless_shot_renders_real_tree() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = TempFile(
        std::env::temp_dir().join(format!("caution-native-shot-{}-{nanos}.png", std::process::id())),
    );
    let shot_path = tmp.0.to_string_lossy().into_owned();

    let res = native::run(
        |s| {
            s.set_title("Native Shot Test");
            s.set_menu([
                Menu::new(
                    "File",
                    [
                        MenuItem::new("Open", || {}).key("cmd+o"),
                        MenuItem::sep(),
                        MenuItem::new("Quit", || {}).key("cmd+q"),
                    ],
                ),
                Menu::new("Edit", [MenuItem::new("Copy", || {}).key("cmd+c")]),
            ]);
            panel().bg("#16181d").kids([vstack()
                .anchor(A::FILL)
                .pad(16.0)
                .gap(12.0)
                .kids([
                    label("Hello Caution").font_size(18.0).weight(600).color("#e8ecf4"),
                    button("Primary Action").primary(),
                ])])
        },
        native::Options {
            title: "Native Shot Test".into(),
            w: 320,
            h: 200,
            in_window_menu: true,
            shot: shot_path,
            settle_ms: 50.0,
            ..Default::default()
        },
    );
    assert!(res.is_ok(), "native::run failed: {res:?}");

    let img = image::open(&tmp.0)
        .expect("shot PNG should exist and decode")
        .to_rgba8();
    assert_eq!(img.dimensions(), (640, 400), "expected 2x 320x200 PNG");

    let mut colors: HashSet<[u8; 3]> = HashSet::new();
    for p in img.pixels() {
        assert_eq!(p[3], 0xff, "every pixel in shot PNG must have opaque alpha");
        colors.insert([p[0], p[1], p[2]]);
    }
    assert!(
        colors.len() > 8,
        "shot PNG looks blank (only {} distinct RGB colors)",
        colors.len()
    );
}

#[test]
fn native_run_headless_shot_loads_add_font_data() {
    let font_bytes: &'static [u8] = include_bytes!("../../caution-text/fonts/go/Go-Mono-Bold.ttf");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let custom_tmp = TempFile(std::env::temp_dir().join(format!(
        "caution-native-font-custom-{}-{nanos}.png",
        std::process::id()
    )));
    let default_tmp = TempFile(std::env::temp_dir().join(format!(
        "caution-native-font-default-{}-{nanos}.png",
        std::process::id()
    )));

    let run_shot = |path: &std::path::Path, use_custom_font: bool| {
        let res = native::run(
            move |s| {
                s.set_title("Native Font Fetch Test");
                if use_custom_font {
                    s.add_font_data("EmbeddedMono", [font_bytes.to_vec()]);
                    s.set_fonts("EmbeddedMono", "EmbeddedMono", [] as [&str; 0]);
                }
                panel().bg("#16181d").kids([vstack()
                    .anchor(A::FILL)
                    .pad(16.0)
                    .kids([label("Hamburgefonstiv 0123")
                        .font_size(20.0)
                        .color("#f4f6fa")])])
            },
            native::Options {
                title: "Native Font Fetch Test".into(),
                w: 320,
                h: 120,
                shot: path.to_string_lossy().into_owned(),
                settle_ms: 50.0,
                ..Default::default()
            },
        );
        assert!(res.is_ok(), "native::run (use_custom_font={use_custom_font}) failed: {res:?}");
    };

    run_shot(&custom_tmp.0, true);
    run_shot(&default_tmp.0, false);

    let img_custom = image::open(&custom_tmp.0).expect("custom font PNG").to_rgba8();
    let img_default = image::open(&default_tmp.0).expect("default font PNG").to_rgba8();
    assert_eq!(img_custom.dimensions(), (640, 240));
    assert_eq!(img_default.dimensions(), (640, 240));

    let diff_pixels = img_custom
        .pixels()
        .zip(img_default.pixels())
        .filter(|(a, b)| a != b)
        .count();
    assert!(
        diff_pixels > 50,
        "expected Session::add_font_data (/fonts/<sha256>) to visibly alter rendered glyphs via native fetch, only {diff_pixels} pixels differed"
    );
}
