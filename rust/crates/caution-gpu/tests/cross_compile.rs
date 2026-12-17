//! The hlsl_test.go counterpart: every built-in and user program must translate to the shading
//! languages wgpu hands the drivers (MSL for Metal, HLSL for DX12, GLSL ES 3.0 for WebGL2).
use caution_gpu::shaders::{compile_user_frag, BLIT_WGSL, PASSTHROUGH_FRAG, QUAD_VERT_WGSL, UBER_WGSL};
use naga::back::{glsl, hlsl, msl};
use naga::valid::{Capabilities, ValidationFlags, Validator};

fn targets(name: &str, module: &naga::Module) {
    let info = Validator::new(ValidationFlags::all(), Capabilities::empty()).validate(module).unwrap();
    let (src, _) = msl::write_string(module, &info, &msl::Options::default(), &msl::PipelineOptions::default())
        .unwrap_or_else(|e| panic!("{name}: msl: {e:?}"));
    assert!(src.contains("metal"), "{name}");

    let opts = hlsl::Options { shader_model: hlsl::ShaderModel::V5_1, ..Default::default() };
    let popts = hlsl::PipelineOptions::default();
    let mut out = String::new();
    hlsl::Writer::new(&mut out, &opts, &popts).write(module, &info, None).unwrap_or_else(|e| panic!("{name}: hlsl: {e:?}"));
    assert!(out.contains("SV_Position") || out.contains("SV_Target0"), "{name}: {out}");

    for ep in &module.entry_points {
        let opts = glsl::Options { version: glsl::Version::Embedded { version: 300, is_webgl: true }, ..Default::default() };
        let popts = glsl::PipelineOptions { shader_stage: ep.stage, entry_point: ep.name.clone(), multiview: None };
        let mut out = String::new();
        glsl::Writer::new(&mut out, module, &info, &opts, &popts, naga::proc::BoundsCheckPolicies::default())
            .and_then(|mut w| w.write())
            .unwrap_or_else(|e| panic!("{name}/{}: glsl es: {e:?}", ep.name));
        assert!(out.starts_with("#version 300 es"), "{name}");
    }
}

#[test]
fn builtins_translate() {
    // wgpu resolves pipeline-overridable constants before translating; do the same for both blit variants
    let srgb = BLIT_WGSL.replace("override SRGB_TARGET: bool = false;", "const SRGB_TARGET: bool = true;");
    let unorm = BLIT_WGSL.replace("override SRGB_TARGET: bool = false;", "const SRGB_TARGET: bool = false;");
    for (name, src) in [("uber", UBER_WGSL), ("quad_vert", QUAD_VERT_WGSL), ("blit_srgb", &srgb), ("blit", &unorm)] {
        targets(name, &naga::front::wgsl::parse_str(src).unwrap());
    }
}

#[test]
fn user_programs_translate() {
    for (name, frag, names, content) in [
        ("composite", PASSTHROUGH_FRAG, vec!["amount", "bad name"], true),
        ("quad", "vec4 effect(vec2 uv) { return vec4(uv, fract(u_time), 1.0) * amount; }", vec!["amount"], false),
        ("clocked", "vec4 effect(vec2 uv) { return vec4(sin(u_clock + uv.x * 6.28) * 0.5 + 0.5) * vec4(u_res / u_res, 1.0, 1.0); }", vec![], false),
        ("blur", "vec4 effect(vec2 uv) { vec2 px = 1.0 / u_res; vec4 c = vec4(0.0); for (int i = -2; i <= 2; i++) { c += src(uv + vec2(float(i) * px.x * radius, 0.0)); } return c / 5.0; }", vec!["radius"], true),
        (
            "demo_crt",
            "vec4 effect(vec2 uv) { vec2 c = uv * 2.0 - 1.0; c *= 1.0 + 0.06 * dot(c, c); vec2 suv = (c + 1.0) * 0.5; vec4 col = src(suv); float scan = 0.86 + 0.14 * sin(suv.y * u_res.y * 3.14159); col.rgb = mix(col.rgb, col.rgb * vec3(0.5, 1.1, 0.55), 0.6) * scan; col.rgb *= 1.0 - 0.3 * dot(c, c); return col; }",
            vec![],
            true,
        ),
        (
            "demo_torus",
            "float sdTorus(vec3 p, vec2 t) { vec2 q = vec2(length(p.xz) - t.x, p.y); return length(q) - t.y; } vec3 rot(vec3 p) { float ca = cos(u_time * 0.6 * u_speed), sa = sin(u_time * 0.6 * u_speed); p.xz = mat2(ca, -sa, sa, ca) * p.xz; return p; } float map(vec3 p) { return sdTorus(rot(p), vec2(0.82, 0.34)); } vec4 effect(vec2 uv) { vec2 sc = uv * 2.0 - 1.0; sc.x *= u_res.x / u_res.y; sc.y = -sc.y; vec3 ro = vec3(0.0, 0.0, -2.7); vec3 rd = normalize(vec3(sc, 1.7)); float t = 0.0; float d = 1e9; for (int i = 0; i < 72; i++) { d = map(ro + rd * t); if (d < 0.001 || t > 7.0) break; t += d; } vec3 col = vec3(0.05, 0.055, 0.07); if (d < 0.01) { vec3 p = ro + rd * t; vec2 e = vec2(0.0025, 0.0); vec3 n = normalize(vec3(map(p + e.xyy) - map(p - e.xyy), map(p + e.yxy) - map(p - e.yxy), map(p + e.yyx) - map(p - e.yyx))); vec3 l = normalize(vec3(0.5, 0.8, -0.6)); float dif = clamp(dot(n, l), 0.0, 1.0); float spe = pow(clamp(dot(reflect(-l, n), -rd), 0.0, 1.0), 24.0); col = vec3(0.31, 0.55, 1.0) * (0.12 + 0.88 * dif) + spe * 0.55; } return vec4(col, 1.0); }",
            vec!["u_speed"],
            false,
        ),
        (
            "switchboard_pulse",
            "vec4 effect(vec2 uv) { vec2 p = uv * u_res; vec2 q = abs(p - 0.5 * u_res) - (0.5 * u_res - rad); float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - rad; float m = clamp(0.5 - d, 0.0, 1.0); float a = amp * (0.5 - 0.5 * cos(u_time * 1.5708)); float n = fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715)))); vec3 c = mix(vec3(baseR, baseG, baseB), vec3(tintR, tintG, tintB), a) + (n - 0.5) * 0.996 / 255.0; return vec4(c * m, m); }",
            vec!["amp", "baseB", "baseG", "baseR", "rad", "tintB", "tintG", "tintR"],
            false,
        ),
        (
            "switchboard_background",
            "vec4 effect(vec2 uv) { vec2 p = uv * u_res; vec3 a = vec3(aR, aG, aB); vec3 b = vec3(bR, bG, bB); if (kind < 1.5) { float r = radians(angle); vec2 d = vec2(sin(r), -cos(r)); float reach = abs(d.x) * u_res.x + abs(d.y) * u_res.y; float t = clamp(dot(p - 0.5 * u_res, d) / reach + 0.5, 0.0, 1.0); return vec4(mix(a, b, t), 1.0); } vec2 e = mod(p, spacing); float m; if (kind < 2.5) { m = clamp(1.8 - length(e - 0.5 * spacing), 0.0, 1.0); } else { vec2 l = min(e, spacing - e); m = clamp(1.0 - min(l.x, l.y), 0.0, 1.0); } return vec4(mix(a, b, m), 1.0); }",
            vec!["aB", "aG", "aR", "angle", "bB", "bG", "bR", "kind", "spacing"],
            false,
        ),
    ] {
        let m = compile_user_frag(frag, &names, content).unwrap_or_else(|e| panic!("{name}: {e}"));
        targets(name, &m.module);
    }
}
