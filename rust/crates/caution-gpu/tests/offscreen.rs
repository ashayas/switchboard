//! End-to-end pixels through the real wgpu backend. Skips when no adapter exists.
use std::sync::Arc;

use caution_gfx::{self as gfx, corner_radius, hex, new_font, r, rgba, Corners, DisplayList, FontOpts, RectOpts, Uniforms};
use caution_gpu::Offscreen;

fn off() -> Option<Offscreen> {
    Offscreen::new().map_err(|e| eprintln!("skipping: {e}")).ok()
}

#[test]
fn shapes_text_layers_shaders() {
    let Some(mut o) = off() else { return };
    let mut dl = DisplayList::new();
    dl.fill(r(10.0, 10.0, 40.0, 20.0), rgba(1.0, 0.0, 0.0, 1.0), Corners::default());
    dl.rect(r(60.0, 10.0, 40.0, 20.0), rgba(0.0, 0.0, 0.0, 0.0), RectOpts { radius: corner_radius(6.0), border_width: 2.0, border_color: Some(gfx::WHITE) });
    dl.shadow(r(10.0, 50.0, 40.0, 20.0), rgba(0.0, 0.0, 0.0, 0.8), 8.0, corner_radius(4.0), 0.0, 0.0);
    dl.text("Hello", 10.0, 80.0, new_font(16.0, FontOpts::default()), gfx::WHITE);
    dl.begin_layer(r(120.0, 10.0, 40.0, 40.0));
    dl.fill(r(120.0, 10.0, 40.0, 40.0), rgba(0.0, 0.0, 1.0, 1.0), Corners::default());
    let mut u = Uniforms::new();
    u.push(("amount".into(), 0.5));
    dl.end_layer("vec4 effect(vec2 uv) { return src(uv) * amount; }", u, false);
    dl.shader_quad(r(120.0, 60.0, 40.0, 40.0), "vec4 effect(vec2 uv) { return vec4(0.0, 1.0, 0.0, 1.0); }", Uniforms::new(), false);
    let dl = Arc::new(dl);
    let bg = hex("#16181d");
    let img = o.render(&dl, bg, 200.0, 120.0, 2.0, 1.0).unwrap();
    assert_eq!((img.width, img.height), (400, 240));
    assert_eq!(img.pixel(60, 40), [255, 0, 0, 255], "fill");
    assert_eq!(img.pixel(2, 2), [0x16, 0x18, 0x1d, 255], "background");
    assert_eq!(img.pixel(160, 40), [0x16, 0x18, 0x1d, 255], "border interior is transparent");
    assert_eq!(img.pixel(122, 40)[0], 255, "border");
    assert_eq!(img.pixel(280, 60), [0x0b, 0x0c, 0x8e, 255], "layer composite at half strength");
    assert_eq!(img.pixel(280, 160), [0, 255, 0, 255], "shader quad");
    let shadow = img.pixel(30, 120);
    assert!(shadow[0] < 0x16, "shadow darkens: {shadow:?}");
    let ink = (160..200).flat_map(|y| (20..120).map(move |x| (x, y))).filter(|&(x, y)| img.pixel(x, y)[0] > 0x80).count();
    assert!(ink > 50, "text drew {ink} bright pixels");

    // the same list again is a clean damage frame and the pixels are unchanged
    let again = o.render(&dl, bg, 200.0, 120.0, 2.0, 1.0).unwrap();
    assert_eq!(again, img);
    assert_eq!(o.renderer.frames.damage, 1);

    // move one rect: a damage frame that must equal a full repaint of the new list
    let mut dl2 = DisplayList::new();
    for c in dl.cmds.iter() {
        dl2.cmds.push(c.clone());
    }
    dl2.cmds[0].rect.x = 14.0;
    let dl2 = Arc::new(dl2);
    let partial = o.render(&dl2, bg, 200.0, 120.0, 2.0, 1.0).unwrap();
    assert_eq!(o.renderer.frames.damage, 2);
    let mut fresh = Offscreen::new().unwrap();
    let full = fresh.render(&dl2, bg, 200.0, 120.0, 2.0, 1.0).unwrap();
    assert_eq!(partial, full, "damage repaint differs from a full repaint");
}

#[test]
fn png_roundtrip() {
    let Some(mut o) = off() else { return };
    let mut dl = DisplayList::new();
    dl.fill(r(0.0, 0.0, 5.0, 5.0), rgba(1.0, 1.0, 1.0, 0.5), Corners::default());
    let img = o.render(&Arc::new(dl), rgba(0.0, 0.0, 0.0, 1.0), 10.0, 10.0, 1.0, 0.0).unwrap();
    let png = img.to_png().unwrap();
    let back = image::load_from_memory(&png).unwrap().to_rgba8();
    assert_eq!(back.get_pixel(1, 1).0, [128, 128, 128, 255]);
}

#[test]
fn render_png_2x_opaque_and_data_uri_image() {
    let Some(mut o) = off() else { return };
    // Build a 2x2 solid cyan PNG encoded as a data: URI
    let mut raw_img = image::RgbaImage::new(2, 2);
    for p in raw_img.pixels_mut() {
        *p = image::Rgba([0, 200, 255, 255]);
    }
    let mut png_bytes = std::io::Cursor::new(Vec::new());
    raw_img.write_to(&mut png_bytes, image::ImageFormat::Png).unwrap();
    let b64 = {
        const LUT: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let bytes = png_bytes.into_inner();
        let mut s = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = *chunk.get(1).unwrap_or(&0) as u32;
            let b2 = *chunk.get(2).unwrap_or(&0) as u32;
            let n = (b0 << 16) | (b1 << 8) | b2;
            s.push(LUT[((n >> 18) & 63) as usize] as char);
            s.push(LUT[((n >> 12) & 63) as usize] as char);
            s.push(if chunk.len() > 1 { LUT[((n >> 6) & 63) as usize] as char } else { '=' });
            s.push(if chunk.len() > 2 { LUT[(n & 63) as usize] as char } else { '=' });
        }
        s
    };
    let uri = format!("data:image/png;base64,{b64}");
    let mut dl = DisplayList::new();
    dl.image(r(10.0, 10.0, 20.0, 20.0), uri, gfx::Fit::Fill, Corners::default());
    let dl = Arc::new(dl);

    // Kick off image load, wait for decode+upload, then capture 2x PNG
    o.wait_images(&dl, std::time::Duration::from_secs(2));
    let dir = std::env::temp_dir().join(format!("caution-gpu-render-png-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("shot.png");
    o.render_png(&dl, rgba(0.1, 0.2, 0.3, 0.25), 50, 40, &path).unwrap();

    let decoded = image::open(&path).unwrap().to_rgba8();
    assert_eq!((decoded.width(), decoded.height()), (100, 80), "RenderPNG must be exact 2x");
    assert_eq!(decoded.get_pixel(40, 40).0, [0, 200, 255, 255], "decoded data: image");
    assert!(decoded.pixels().all(|p| p.0[3] == 0xff), "alpha forced to 0xff");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn multi_damage_rects_and_rounded_clip_match_full_render() {
    let Some(mut o) = off() else { return };
    let build = |x1: f32, x2: f32, label: &str| {
        let mut dl = DisplayList::new();
        dl.fill(r(0.0, 0.0, 320.0, 180.0), hex("#16181d"), Corners::default());
        dl.push_round_clip(r(8.0, 8.0, 96.0, 64.0), 10.0);
        dl.fill(r(x1, 16.0, 40.0, 28.0), hex("#3a86ff"), corner_radius(6.0));
        dl.text(label, x1 + 4.0, 20.0, new_font(13.0, FontOpts::default()), gfx::WHITE);
        dl.pop_clip();
        dl.push_round_clip(r(180.0, 96.0, 120.0, 64.0), 10.0);
        dl.rect(
            r(x2, 104.0, 56.0, 30.0),
            hex("#2b3040"),
            RectOpts { radius: corner_radius(6.0), border_width: 1.5, border_color: Some(hex("#ffbe0b")) },
        );
        dl.pop_clip();
        Arc::new(dl)
    };
    let bg = hex("#16181d");
    let dl1 = build(16.0, 190.0, "alpha");
    let first = o.render(&dl1, bg, 320.0, 180.0, 2.0, 1.0).unwrap();
    // Same Arc clean frame must match bit-for-bit
    let clean = o.render(&dl1, bg, 320.0, 180.0, 2.0, 1.0).unwrap();
    assert_eq!(clean, first);
    assert_eq!(o.renderer.frames.damage, 1);

    // Move two disjoint items simultaneously to exercise multi-rect damage coalescing
    let dl2 = build(24.0, 204.0, "beta");
    let partial = o.render(&dl2, bg, 320.0, 180.0, 2.0, 1.0).unwrap();
    assert_eq!(o.renderer.frames.damage, 2);
    assert!(o.renderer.stats.damage_rects >= 2, "expected multiple damage rects, got {:?}", o.renderer.stats);

    let mut fresh = Offscreen::new().unwrap();
    let full = fresh.render(&dl2, bg, 320.0, 180.0, 2.0, 1.0).unwrap();
    assert_eq!(partial, full, "multi-rect damage repaint differs from full repaint");
}
