//! Parity with the Go implementation: testdata/go-golden.json was produced by
//! running caution v1.9.3's terminal/text (go-text HarfBuzz + x/image/vector)
//! on darwin/arm64. Regenerate with the harness in testdata/golden-harness.go.
mod common;
use caution_text::*;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

fn golden() -> Value {
    serde_json::from_str(include_str!("../testdata/go-golden.json")).unwrap()
}

/// Switchboard's app fonts, registered as its measure.go does. Read from the
/// Go checkout (not vendored here); `None` skips the app-font parity tests.
fn app_registry() -> Option<Registry> {
    let dir = match std::env::var_os("SWITCHBOARD_GO_DIR") {
        Some(p) => std::path::PathBuf::from(p).join("assets/fonts"),
        None => std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../go/assets/fonts"),
    };
    let reg = Registry::new();
    for (fam, file) in [("Inter", "Inter.ttf"), ("JetBrains Mono", "JetBrainsMono.ttf"), ("Lucide", "Lucide.ttf")] {
        let b = std::fs::read(dir.join(file)).ok()?;
        reg.add(fam, parse_font(b).unwrap());
    }
    reg.set_defaults::<&str>("Inter", "JetBrains Mono", &[]);
    Some(reg)
}

#[test]
fn shaping_matches_go() {
    check_shapes(&golden(), Registry::new(), 0.0);
}

#[test]
fn rasters_match_go() {
    check_rasters(&golden(), Registry::new());
}

#[test]
fn app_fonts_shaping_matches_go() {
    let Some(reg) = app_registry() else { return eprintln!("switchboard fonts not found; skipped") };
    let g: Value = serde_json::from_str(include_str!("../testdata/go-golden-app.json")).unwrap();
    // variable-font deltas round in float32 in go-text vs ttf-parser: allow
    // 4/64 device px of drift along a line (1/64 per affected advance)
    check_shapes(&g, reg, 4.0);
}

#[test]
fn app_fonts_rasters_match_go() {
    let Some(reg) = app_registry() else { return eprintln!("switchboard fonts not found; skipped") };
    let g: Value = serde_json::from_str(include_str!("../testdata/go-golden-app.json")).unwrap();
    check_rasters(&g, reg);
}

fn f32v(v: &Value) -> f32 {
    v.as_f64().unwrap() as f32
}

fn check_shapes(g: &Value, reg: Registry, drift64: f32) {
    let mut s = Shaper::new(reg);
    let mut names: HashMap<u32, String> = HashMap::new();
    let (mut bad_w, mut bad_g, mut total) = (0, 0, 0);
    let mut report = String::new();
    for c in g["shape"].as_array().unwrap() {
        total += 1;
        let text = c["text"].as_str().unwrap();
        let f = common::font(
            f32v(&c["size"]),
            c["weight"].as_i64().unwrap() as i32,
            c["italic"].as_bool().unwrap(),
            c["mono"].as_bool().unwrap(),
            "",
        );
        let dpr = f32v(&c["dpr"]);
        let run = s.shape(&f, dpr, text);
        let tag = format!("{text:?} size={} w={} i={} m={} dpr={dpr}", f.size, f.weight, f.italic, f.mono);
        let dt = drift64 / 64.0 / dpr + 1e-5;
        if (run.width - f32v(&c["width"])).abs() > dt || run.ascent != f32v(&c["ascent"]) || run.descent != f32v(&c["descent"]) {
            bad_w += 1;
            report += &format!(
                "metrics {tag}: rust ({}, {}, {}) go ({}, {}, {})\n",
                run.width, run.ascent, run.descent, c["width"], c["ascent"], c["descent"]
            );
        }
        let want = c["glyphs"].as_array().map(|v| v.as_slice()).unwrap_or(&[]);
        let mut ok = want.len() == run.glyphs.len();
        for (i, (pg, wg)) in run.glyphs.iter().zip(want).enumerate() {
            // Known gap: HarfBuzz's fallback mark positioning (fonts without
            // GPOS marks) rounds in scaled units; rustybuzz positions in font
            // units, so mark offsets may differ by 1/64 device px.
            let mark = i > 0 && run.glyphs[i - 1].cluster == pg.cluster;
            let tol = if mark { 1.0 / 64.0 / dpr + 1e-6 } else { 0.0 } + if drift64 > 0.0 { dt } else { 0.0 };
            let n = names.len();
            let name = names.entry(pg.face.as_ref().unwrap().id()).or_insert_with(|| format!("f{n}")).clone();
            if pg.gid as i64 != wg["gid"].as_i64().unwrap()
                || pg.cluster as i64 != wg["cluster"].as_i64().unwrap()
                || (pg.x - f32v(&wg["x"])).abs() > tol
                || name != wg["face"].as_str().unwrap()
            {
                ok = false;
            }
        }
        if !ok {
            bad_g += 1;
            let got: Vec<_> = run.glyphs.iter().map(|g| (g.gid, g.cluster, g.x)).collect();
            let w: Vec<_> = want.iter().map(|g| (g["gid"].clone(), g["cluster"].clone(), g["x"].clone())).collect();
            report += &format!("glyphs {tag}:\n  rust {got:?}\n  go   {w:?}\n");
        }
    }
    if bad_w + bad_g > 0 {
        let lines: Vec<&str> = report.lines().take(60).collect();
        panic!("{bad_w} metric and {bad_g} glyph mismatches of {total}\n{}", lines.join("\n"));
    }
}

fn check_rasters(g: &Value, reg: Registry) {
    let mut s = Shaper::new(reg.clone());
    let mut a = Atlas::new(reg);
    let (mut bad, mut total) = (0, 0);
    let mut report = String::new();
    for r in g["raster"].as_array().unwrap() {
        total += 1;
        let text = r["text"].as_str().unwrap();
        let (size, dpr) = (f32v(&r["size"]), f32v(&r["dpr"]));
        let phase = r["phase"].as_i64().unwrap() as i32;
        let gid = r["gid"].as_i64().unwrap() as u16;
        let run = s.shape(&common::plain(size), dpr, text);
        let face = run.glyphs.iter().find(|g| g.gid == gid).unwrap().face.clone().unwrap();
        let gl = a.get(&face, size, dpr, gid, phase).unwrap();
        let mut h = Sha256::new();
        for y in gl.y0..gl.y1 {
            for x in gl.x0..gl.x1 {
                h.update([a.pixels()[(y as usize * ATLAS_SIZE + x as usize) * 4]]);
            }
        }
        let hash: String = h.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect();
        let got = (gl.w, gl.h, gl.bx, gl.by);
        let want = (
            r["w"].as_i64().unwrap() as i32,
            r["h"].as_i64().unwrap() as i32,
            r["bx"].as_i64().unwrap() as i32,
            r["by"].as_i64().unwrap() as i32,
        );
        if got != want || hash != r["hash"].as_str().unwrap() {
            bad += 1;
            if bad <= 20 {
                report += &format!("{text:?} size={size} dpr={dpr} gid={gid} phase={phase}: rust {got:?} {hash} go {want:?} {}\n", r["hash"]);
            }
        }
    }
    assert_eq!(bad, 0, "{bad} of {total} rasters differ\n{report}");
}
