//! Port of render/shaders.go.
//!
//! The SDF uber-shader is hand-translated to WGSL with the same math as the GLSL in Go
//! (`vertSrc`/`fragSrc`). User FX shaders stay GLSL: they are `vec4 effect(vec2 uv)` fragments
//! wrapped like Go's `wrapUserFrag`, then compiled at runtime with naga's GLSL frontend.
//!
//! Go hands the wrapped source to glslang as GLSL 4.50 with loose `uniform float x;`
//! declarations, and shaderx reflects their offsets. naga only accepts uniforms inside blocks and
//! has no combined `sampler2D` objects, so [`user_frag_glsl450`] emits the same program with every
//! uniform gathered into one std140 block whose layout we compute ourselves ([`UniformLayout`]),
//! and `u_tex` defined as `sampler2D(u_tex_t, u_smp)`. User code sees the same names either way.

use std::collections::HashMap;

/// Floats per instance: rect, radii, color, border, params, uv, clip (7 × vec4).
pub const INSTANCE_FLOATS: usize = 28;

pub const MODE_RECT: u32 = 0;
pub const MODE_SHADOW: u32 = 1;
pub const MODE_TEXTURED: u32 = 2;
pub const MODE_SOLID: u32 = 3;

/// WGSL translation of `vertSrc` + `fragSrc`. Bindings: group 0 binding 0 is the per-draw
/// uniform block (dynamic offset), group 1 is the texture and its sampler.
pub const UBER_WGSL: &str = r#"
struct U {
  u_view: vec2<f32>,
  u_origin: vec2<f32>,
  u_flipY: f32,
}

@group(0) @binding(0) var<uniform> g: U;
@group(1) @binding(0) var u_tex: texture_2d<f32>;
@group(1) @binding(1) var u_smp: sampler;

struct VOut {
  @builtin(position) position: vec4<f32>,
  @location(0) v_pos: vec2<f32>,
  @location(1) v_uv: vec2<f32>,
  @location(2) @interpolate(flat) v_rect: vec4<f32>,
  @location(3) @interpolate(flat) v_radii: vec4<f32>,
  @location(4) @interpolate(flat) v_color: vec4<f32>,
  @location(5) @interpolate(flat) v_border: vec4<f32>,
  @location(6) @interpolate(flat) v_params: vec4<f32>,
  @location(7) @interpolate(flat) v_clip: vec4<f32>,
}

fn premul(c: vec4<f32>) -> vec4<f32> { return vec4<f32>(c.rgb * c.a, c.a); }

@vertex
fn vs_main(
  @location(0) a_unit: vec2<f32>,
  @location(1) i_rect: vec4<f32>,
  @location(2) i_radii: vec4<f32>,
  @location(3) i_color: vec4<f32>,
  @location(4) i_border: vec4<f32>,
  @location(5) i_params: vec4<f32>,
  @location(6) i_uv: vec4<f32>,
  @location(7) i_clip: vec4<f32>,
) -> VOut {
  let mode = i32(i_params.y + 0.5);
  var margin: f32;
  if (mode == 1) {
    margin = i_params.z * 2.5 + 1.0;
  } else if (mode >= 2) {
    margin = 0.0;
  } else {
    margin = 1.0;
  }
  let qmin = i_rect.xy - vec2<f32>(margin);
  let qsize = i_rect.zw + vec2<f32>(margin * 2.0);
  let pos = qmin + a_unit * qsize;

  var o: VOut;
  o.v_pos = pos;
  o.v_uv = mix(i_uv.xy, i_uv.zw, a_unit);
  o.v_rect = i_rect;
  o.v_radii = i_radii;
  o.v_color = i_color;
  o.v_border = i_border;
  var params = i_params;
  if (i_params.w <= 0.0) {
    let cmax = i_clip.xy + i_clip.zw;
    let qmax = qmin + qsize;
    if (qmin.x >= i_clip.x + 0.5 && qmin.y >= i_clip.y + 0.5 && qmax.x <= cmax.x - 0.5 && qmax.y <= cmax.y - 0.5) {
      params.w = -1.0;
    } else {
      params.w = 0.0;
    }
  }
  o.v_params = params;
  o.v_clip = i_clip;

  let ndc = (pos - g.u_origin) / g.u_view * 2.0 - 1.0;
  o.position = vec4<f32>(ndc.x, g.u_flipY * ndc.y, 0.0, 1.0);
  return o;
}

fn sdRoundRect(p: vec2<f32>, hs: vec2<f32>, r: vec4<f32>) -> f32 {
  let r2 = select(r.xw, r.yz, p.x >= 0.0);
  let rad = min(select(r2.x, r2.y, p.y >= 0.0), min(hs.x, hs.y));
  let q = abs(p) - hs + rad;
  return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0))) - rad;
}

@fragment
fn fs_main(in: VOut) -> @location(0) vec4<f32> {
  var result: vec4<f32>;
  if (in.v_params.y < 0.5) {
    let hs = in.v_rect.zw * 0.5;
    let d = sdRoundRect(in.v_pos - (in.v_rect.xy + hs), hs, in.v_radii);
    let cov = clamp(0.5 - d, 0.0, 1.0);
    let bw = in.v_params.x;
    if (bw > 0.0) {
      let inner = clamp(0.5 - (d + bw), 0.0, 1.0);
      result = premul(in.v_color) * inner + premul(in.v_border) * (cov - inner);
    } else {
      result = premul(in.v_color) * cov;
    }
  } else if (in.v_params.y > 1.5) {
    if (in.v_params.y < 2.5) {
      // explicit level 0: allowed in non-uniform control flow and avoids sampling for non-textured modes
      let texel = textureSampleLevel(u_tex, u_smp, in.v_uv, 0.0);
      result = texel * premul(in.v_color);
      if (in.v_radii.x + in.v_radii.y + in.v_radii.z + in.v_radii.w > 0.0) {
        let hs = in.v_rect.zw * 0.5;
        let d = sdRoundRect(in.v_pos - (in.v_rect.xy + hs), hs, in.v_radii);
        result *= clamp(0.5 - d, 0.0, 1.0);
      }
    } else {
      result = premul(in.v_color);
    }
  } else {
    let hs = in.v_rect.zw * 0.5;
    let d = sdRoundRect(in.v_pos - (in.v_rect.xy + hs), hs, in.v_radii);
    let blur = max(in.v_params.z, 0.01);
    let t = 1.0 - smoothstep(-blur, blur, d);
    result = premul(in.v_color) * (t * t);
  }

  if (in.v_params.w >= 0.0) {
    var clipCov: f32;
    if (in.v_params.w > 0.0) {
      let chs = in.v_clip.zw * 0.5;
      clipCov = clamp(0.5 - sdRoundRect(in.v_pos - (in.v_clip.xy + chs), chs, vec4<f32>(in.v_params.w)), 0.0, 1.0);
    } else {
      let cmax = in.v_clip.xy + in.v_clip.zw;
      let cc = clamp(min(in.v_pos - in.v_clip.xy, cmax - in.v_pos) + 0.5, vec2<f32>(0.0), vec2<f32>(1.0));
      clipCov = cc.x * cc.y;
    }
    return result * clipCov;
  }

  return result;
}
"#;

/// WGSL translation of `quadVertSrc`. Its uniform struct is the fixed prefix of every user
/// block (see [`UniformLayout`]), so one buffer binding feeds both stages.
pub const QUAD_VERT_WGSL: &str = r#"
struct U {
  u_rect: vec4<f32>,
  u_uvrect: vec4<f32>,
  u_view: vec2<f32>,
  u_origin: vec2<f32>,
  u_res: vec2<f32>,
  u_flipY: f32,
  u_time: f32,
  u_clock: f32,
}

@group(0) @binding(0) var<uniform> g: U;

struct VOut {
  @builtin(position) position: vec4<f32>,
  @location(0) v_uv: vec2<f32>,
}

@vertex
fn vs_main(@location(0) a_unit: vec2<f32>) -> VOut {
  let pos = g.u_rect.xy + a_unit * g.u_rect.zw;
  var o: VOut;
  o.v_uv = mix(g.u_uvrect.xy, g.u_uvrect.zw, a_unit);
  let ndc = (pos - g.u_origin) / g.u_view * 2.0 - 1.0;
  o.position = vec4<f32>(ndc.x, g.u_flipY * ndc.y, 0.0, 1.0);
  return o;
}
"#;

/// Fullscreen copy (the Metal backend's `blitSrc`). `SRGB_TARGET` decodes so that a surface
/// that only offers an sRGB format re-encodes to the same bytes Go writes to its unorm drawable.
pub const BLIT_WGSL: &str = r#"
@group(0) @binding(0) var t: texture_2d<f32>;
@group(0) @binding(1) var s: sampler;
override SRGB_TARGET: bool = false;

struct V { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> }

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> V {
  let p = vec2<f32>(f32(vid & 1u), f32(vid >> 1u));
  var o: V;
  o.pos = vec4<f32>(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
  o.uv = p;
  return o;
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
  let lo = c / 12.92;
  let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
  return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_main(in: V) -> @location(0) vec4<f32> {
  let c = textureSampleLevel(t, s, in.uv, 0.0);
  if (SRGB_TARGET) {
    return vec4<f32>(to_linear(c.rgb), c.a);
  }
  return c;
}
"#;

/// Go's `passthroughFrag`.
pub const PASSTHROUGH_FRAG: &str = "vec4 effect(vec2 uv) { return src(uv); }";

/// Go's `identRe`: `^[a-zA-Z_][a-zA-Z0-9_]*$`.
pub fn is_ident(s: &str) -> bool {
    let mut b = s.bytes();
    match b.next() {
        Some(c) if c.is_ascii_alphabetic() || c == b'_' => {}
        _ => return false,
    }
    b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

/// Byte-for-byte port of Go's `wrapUserFrag`. Kept for parity tests; the wgpu device compiles
/// [`user_frag_glsl450`] instead.
pub fn wrap_user_frag(frag: &str, uniform_names: &[&str], with_content: bool) -> String {
    let mut decls = String::new();
    for n in uniform_names {
        if is_ident(n) {
            decls.push_str("uniform float ");
            decls.push_str(n);
            decls.push_str(";\n");
        }
    }
    let src = if with_content {
        "uniform sampler2D u_tex;\nvec4 src(vec2 uv) {\n  if (uv.x < 0.0 || uv.y < 0.0 || uv.x > 1.0 || uv.y > 1.0) return vec4(0.0);\n  return texture(u_tex, uv);\n}"
    } else {
        ""
    };
    format!(
        "uniform vec2 u_res;\nuniform float u_time;\nuniform float u_clock;\nin vec2 v_uv;\nout vec4 o_color;\n{src}\n{decls}{frag}\nvoid main() {{ o_color = effect(v_uv); }}"
    )
}

/// Byte offsets of every uniform a pipeline accepts: the Rust side of shaderx's reflection.
///
/// The user std140 block is laid out as
/// `vec4 u_rect @0, vec4 u_uvrect @16, vec2 u_view @32, vec2 u_origin @40, vec2 u_res @48,
///  float u_flipY @56, float u_time @60, float u_clock @64`, then one float per custom name
/// (identifiers only, in the order given) at 68, 72, …. The uber pipeline's block is
/// `u_view @0, u_origin @8, u_flipY @16`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LayoutKind {
    #[default]
    Custom,
    Uber,
    User,
}

#[derive(Clone, Debug, Default)]
pub struct UniformLayout {
    pub fields: HashMap<String, (usize, usize)>,
    pub size: usize,
    kind: LayoutKind,
    custom: Vec<(Box<str>, usize)>,
}

const USER_PREFIX: &[(&str, usize, usize)] = &[
    ("u_rect", 0, 16),
    ("u_uvrect", 16, 16),
    ("u_view", 32, 8),
    ("u_origin", 40, 8),
    ("u_res", 48, 8),
    ("u_flipY", 56, 4),
    ("u_time", 60, 4),
    ("u_clock", 64, 4),
];
const USER_PREFIX_SIZE: usize = 68;

fn custom_names<'a>(names: &'a [&'a str]) -> impl Iterator<Item = &'a str> + 'a {
    names.iter().enumerate().filter_map(move |(i, n)| {
        let dup = names[..i].contains(n);
        (is_ident(n) && !dup && !USER_PREFIX.iter().any(|(p, _, _)| p == n)).then_some(*n)
    })
}

impl UniformLayout {
    pub fn uber() -> Self {
        let mut fields = HashMap::new();
        fields.insert("u_view".into(), (0, 8));
        fields.insert("u_origin".into(), (8, 8));
        fields.insert("u_flipY".into(), (16, 4));
        UniformLayout { fields, size: 32, kind: LayoutKind::Uber, custom: Vec::new() }
    }

    pub fn user(names: &[&str]) -> Self {
        let mut fields = HashMap::new();
        for (n, off, size) in USER_PREFIX {
            fields.insert((*n).to_string(), (*off, *size));
        }
        let mut off = USER_PREFIX_SIZE;
        let mut custom = Vec::new();
        for n in custom_names(names) {
            fields.insert(n.to_string(), (off, 4));
            custom.push((n.into(), off));
            off += 4;
        }
        UniformLayout { fields, size: (off + 15) & !15, kind: LayoutKind::User, custom }
    }

    /// shaderx `Uniforms.Set`: writes up to the field's size and ignores unknown names.
    #[inline]
    pub fn put(&self, buf: &mut [u8], name: &str, v: &[f32]) {
        let slot = match self.kind {
            LayoutKind::Uber => match name {
                "u_view" => Some((0, 8)),
                "u_origin" => Some((8, 8)),
                "u_flipY" => Some((16, 4)),
                _ => None,
            },
            LayoutKind::User => match name {
                "u_rect" => Some((0, 16)),
                "u_uvrect" => Some((16, 16)),
                "u_view" => Some((32, 8)),
                "u_origin" => Some((40, 8)),
                "u_res" => Some((48, 8)),
                "u_flipY" => Some((56, 4)),
                "u_time" => Some((60, 4)),
                "u_clock" => Some((64, 4)),
                _ => self.custom.iter().find(|(k, _)| &**k == name).map(|(_, off)| (*off, 4)),
            },
            LayoutKind::Custom => self.fields.get(name).copied(),
        };
        if let Some((off, size)) = slot {
            let max_elems = size / 4;
            let n = v.len().min(max_elems);
            for (i, x) in v[..n].iter().enumerate() {
                buf[off + i * 4..off + i * 4 + 4].copy_from_slice(&x.to_le_bytes());
            }
        }
    }
}

/// The program [`wrap_user_frag`] describes, in the GLSL 4.50 dialect naga accepts.
pub fn user_frag_glsl450(frag: &str, uniform_names: &[&str], with_content: bool) -> String {
    let mut s = String::with_capacity(frag.len() + 768);
    s.push_str("#version 450\n");
    s.push_str("layout(set=0, binding=0, std140) uniform U {\n");
    s.push_str("  vec4 u_rect;\n  vec4 u_uvrect;\n  vec2 u_view;\n  vec2 u_origin;\n  vec2 u_res;\n");
    s.push_str("  float u_flipY;\n  float u_time;\n  float u_clock;\n");
    for n in custom_names(uniform_names) {
        s.push_str("  float ");
        s.push_str(n);
        s.push_str(";\n");
    }
    s.push_str("};\n");
    s.push_str("layout(location=0) in vec2 v_uv;\nlayout(location=0) out vec4 o_color;\n");
    if with_content {
        s.push_str("layout(set=1, binding=0) uniform texture2D u_tex_t;\n");
        s.push_str("layout(set=1, binding=1) uniform sampler u_smp;\n");
        s.push_str("#define u_tex sampler2D(u_tex_t, u_smp)\n");
        s.push_str("vec4 src(vec2 uv) {\n  if (uv.x < 0.0 || uv.y < 0.0 || uv.x > 1.0 || uv.y > 1.0) return vec4(0.0);\n  return texture(u_tex, uv);\n}\n");
    }
    s.push_str(frag);
    s.push_str("\nvoid main() { o_color = effect(v_uv); }\n");
    s
}

/// A user fragment shader parsed and validated by naga.
pub struct UserModule {
    pub module: naga::Module,
    pub layout: UniformLayout,
    pub has_texture: bool,
}

/// Compiles a wrapped user fragment with naga's GLSL frontend and validates it, so compile
/// errors surface synchronously (as glslang's do in Go) rather than as wgpu device errors.
pub fn compile_user_frag(frag: &str, uniform_names: &[&str], with_content: bool) -> Result<UserModule, String> {
    let src = user_frag_glsl450(frag, uniform_names, with_content);
    let mut fe = naga::front::glsl::Frontend::default();
    let opts = naga::front::glsl::Options::from(naga::ShaderStage::Fragment);
    let module = fe.parse(&opts, &src).map_err(|e| e.emit_to_string(&src))?;
    let mut v = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty());
    v.validate(&module).map_err(|e| e.emit_to_string(&src))?;
    Ok(UserModule { module, layout: UniformLayout::user(uniform_names), has_texture: with_content })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn validate_wgsl(src: &str) {
        let m = naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
            .validate(&m)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
    }

    #[test]
    fn builtin_shaders_validate() {
        validate_wgsl(UBER_WGSL);
        validate_wgsl(QUAD_VERT_WGSL);
        validate_wgsl(BLIT_WGSL);
    }

    #[test]
    fn wrap_matches_go() {
        let got = wrap_user_frag(PASSTHROUGH_FRAG, &["amount", "bad name"], true);
        let want = "uniform vec2 u_res;\nuniform float u_time;\nuniform float u_clock;\nin vec2 v_uv;\nout vec4 o_color;\nuniform sampler2D u_tex;\nvec4 src(vec2 uv) {\n  if (uv.x < 0.0 || uv.y < 0.0 || uv.x > 1.0 || uv.y > 1.0) return vec4(0.0);\n  return texture(u_tex, uv);\n}\nuniform float amount;\nvec4 effect(vec2 uv) { return src(uv); }\nvoid main() { o_color = effect(v_uv); }";
        assert_eq!(got, want);
        let px = wrap_user_frag("vec4 effect(vec2 uv) { return vec4(1.0); }", &[], false);
        assert!(px.starts_with("uniform vec2 u_res;\nuniform float u_time;\nuniform float u_clock;\nin vec2 v_uv;\nout vec4 o_color;\n\n"));
    }

    // hlsl_test.go's programs, compiled through naga instead of glslang
    #[test]
    fn user_shaders_compile() {
        let m = compile_user_frag(PASSTHROUGH_FRAG, &["amount", "bad name"], true).unwrap();
        assert!(m.has_texture);
        assert_eq!(m.layout.fields["amount"], (68, 4));
        assert!(!m.layout.fields.contains_key("bad name"));
        compile_user_frag("vec4 effect(vec2 uv) { return vec4(uv, fract(u_time), 1.0) * amount; }", &["amount"], false).unwrap();
        compile_user_frag("vec4 effect(vec2 uv) { return texture(u_tex, uv) * u_clock + vec4(u_res, 0.0, 0.0); }", &[], true).unwrap();
        assert!(compile_user_frag("vec4 effect(vec2 uv) { return nope; }", &[], false).is_err());
    }

    #[test]
    fn layout_matches_shader_structs() {
        let names = ["b", "a", "u_time", "b"];
        let src = user_frag_glsl450(
            "vec4 effect(vec2 uv) { return vec4(u_rect.x + u_uvrect.x + u_view.x + u_origin.x + u_res.x + u_flipY + u_time + u_clock + a + b); }",
            &names,
            false,
        );
        let mut fe = naga::front::glsl::Frontend::default();
        let m = fe.parse(&naga::front::glsl::Options::from(naga::ShaderStage::Fragment), &src).unwrap();
        let l = UniformLayout::user(&names);
        let check = |m: &naga::Module| {
            let (_, ty) = m.types.iter().find(|(_, t)| t.name.as_deref() == Some("U")).unwrap();
            let naga::TypeInner::Struct { members, span } = &ty.inner else { panic!() };
            for mem in members {
                let name = mem.name.as_deref().unwrap();
                assert_eq!(l.fields[name].0 as u32, mem.offset, "{name}");
            }
            assert!(*span as usize <= l.size);
        };
        check(&m);
        check(&naga::front::wgsl::parse_str(QUAD_VERT_WGSL).unwrap());
        let u = UniformLayout::uber();
        let m = naga::front::wgsl::parse_str(UBER_WGSL).unwrap();
        let (_, ty) = m.types.iter().find(|(_, t)| t.name.as_deref() == Some("U")).unwrap();
        let naga::TypeInner::Struct { members, .. } = &ty.inner else { panic!() };
        for mem in members {
            assert_eq!(u.fields[mem.name.as_deref().unwrap()].0 as u32, mem.offset);
        }
    }

    #[test]
    fn ident() {
        assert!(is_ident("a_1") && is_ident("_x") && !is_ident("1a") && !is_ident("bad name") && !is_ident(""));
    }
}
