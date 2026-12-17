//! Runs the real wgpu backend headless. Skips (passes) when no adapter exists.
use caution_gpu::{Device, DeviceOptions, Filter, Pipeline, PipelineSpec, WgpuDevice, INSTANCE_FLOATS};

fn dev() -> Option<WgpuDevice> {
    match WgpuDevice::headless_blocking(DeviceOptions::default()) {
        Ok(d) => Some(d),
        Err(e) => {
            eprintln!("skipping: {e}");
            None
        }
    }
}

fn px(p: &[u8], w: i32, x: i32, y: i32) -> [u8; 4] {
    let o = ((y * w + x) * 4) as usize;
    [p[o], p[o + 1], p[o + 2], p[o + 3]]
}

#[test]
fn rect_and_user_shader() {
    let Some(mut d) = dev() else { return };
    let t = d.new_texture(64, 32, Filter::Nearest).unwrap();
    let mut uber = d.new_pipeline(PipelineSpec::Uber).unwrap();
    d.set_target(Some(&t), 64, 32);
    d.clear(0.0, 0.0, 1.0, 1.0);
    uber.set("u_view", &[64.0, 32.0]);
    uber.set("u_origin", &[0.0, 0.0]);
    uber.set("u_flipY", &[-1.0]);
    let mut inst = [0f32; INSTANCE_FLOATS];
    inst[..4].copy_from_slice(&[4.0, 4.0, 16.0, 8.0]); // rect
    inst[8..12].copy_from_slice(&[1.0, 0.0, 0.0, 1.0]); // red
    inst[17] = 0.0; // mode rect
    inst[24..28].copy_from_slice(&[-1e6, -1e6, 2e6, 2e6]);
    d.draw(&uber, None, &inst, 1);
    let names = ["amount"];
    let mut user = d
        .new_pipeline(PipelineSpec::User { frag: "vec4 effect(vec2 uv) { return vec4(0.0, amount, 0.0, 1.0); }", names: &names, with_content: false })
        .unwrap();
    user.set("u_rect", &[40.0, 0.0, 24.0, 32.0]);
    user.set("u_uvrect", &[0.0, 0.0, 1.0, 1.0]);
    user.set("u_view", &[64.0, 32.0]);
    user.set("u_origin", &[0.0, 0.0]);
    user.set("u_flipY", &[-1.0]);
    user.set("amount", &[1.0]);
    d.draw(&user, None, &[], 1);
    let p = d.read_pixels(&t).unwrap();
    assert!(!d.lost());
    assert_eq!(px(&p, 64, 10, 8), [255, 0, 0, 255], "rect");
    assert_eq!(px(&p, 64, 1, 1), [0, 0, 255, 255], "clear");
    assert_eq!(px(&p, 64, 50, 20), [0, 255, 0, 255], "user shader");
    // top-left origin: the rect spans rows 4..12
    assert_eq!(px(&p, 64, 10, 20), [0, 0, 255, 255]);
}

#[test]
fn write_scissor_copy() {
    let Some(mut d) = dev() else { return };
    let src = d.new_texture(8, 8, Filter::Linear).unwrap();
    let rows: Vec<u8> = (0..8 * 4 * 4).map(|i| if i % 4 == 3 { 255 } else { 200 }).collect();
    d.write_texture(&src, 2, &rows).unwrap();
    let dst = d.new_texture(8, 8, Filter::Nearest).unwrap();
    d.set_target(Some(&dst), 8, 8);
    d.set_scissor(Some([0, 0, 2, 2]));
    d.clear(1.0, 0.0, 0.0, 1.0); // clears ignore the scissor
    d.copy(&src); // and so does copy
    let p = d.read_pixels(&dst).unwrap();
    assert_eq!(px(&p, 8, 5, 0), [0, 0, 0, 0]);
    assert_eq!(px(&p, 8, 5, 3), [200, 200, 200, 255]);
    let bad = d.new_pipeline(PipelineSpec::User { frag: "vec4 effect(vec2 uv) { return nope; }", names: &[], with_content: true });
    assert!(bad.is_err());
    assert!(!d.lost());
}
