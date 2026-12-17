//! Port of look.go: background/overlay shaders, `apply_look`, `need_effect`,
//! `apply_need_look`, and `glow_color`.
//! Pure look parsing/validation (`parse_look`, `builtin_look`, `file_fields`) lives in `sb_core::style`.

use caution::{panel, px, shader, Node, A, FX};
use sb_core::style::{
    builtin_look, builtin_theme, hex_rgb, theme_tokens, MIN_PATTERN_SPACING, PULSE_FPS,
};
use sb_core::{Settings, ThemeLook};

use crate::icons::PULSE_FRAG;
use crate::view::{fill, View};

pub const BACKGROUND_FRAG: &str = "
vec4 effect(vec2 uv) {
  vec2 p = uv * u_res;
  vec3 a = vec3(aR, aG, aB);
  vec3 b = vec3(bR, bG, bB);
  if (kind < 1.5) {
    float r = radians(angle);
    vec2 d = vec2(sin(r), -cos(r));
    float reach = abs(d.x) * u_res.x + abs(d.y) * u_res.y;
    float t = clamp(dot(p - 0.5 * u_res, d) / reach + 0.5, 0.0, 1.0);
    return vec4(mix(a, b, t), 1.0);
  }
  vec2 e = mod(p, spacing);
  float m;
  if (kind < 2.5) {
    m = clamp(1.8 - length(e - 0.5 * spacing), 0.0, 1.0);
  } else {
    vec2 l = min(e, spacing - e);
    m = clamp(1.0 - min(l.x, l.y), 0.0, 1.0);
  }
  return vec4(mix(a, b, m), 1.0);
}";

pub const OVERLAY_FRAG: &str = "
vec4 effect(vec2 uv) {
  vec2 p = uv * u_res;
  float line = mod(floor(p.y), 3.0) < 1.0 ? 1.0 : 0.0;
  float s = scan * 0.3 * line;
  vec2 c = (uv - 0.5) * vec2(u_res.x / max(u_res.y, 1.0), 1.0);
  float v = vig * 0.75 * smoothstep(0.35, 1.1, length(c) * 1.2);
  float a = 1.0 - (1.0 - s) * (1.0 - v);
  return vec4(0.0, 0.0, 0.0, a);
}";

/// Port of Go `themeTokens(set, name)`.
pub fn theme_tokens_for(set: &Settings, name: &str) -> sb_core::style::Tokens {
    theme_tokens(set.themes.get(name), name)
}

/// Port of Go `tokenRGB(set, tok)`.
pub fn token_rgb_for(set: &Settings, tok: &str) -> [f64; 3] {
    let toks = theme_tokens_for(set, &set.theme);
    hex_rgb(toks.get(tok).map(String::as_str).unwrap_or(""))
}

/// Port of Go `themeLookOf(set, name)`.
pub fn theme_look_of(set: &Settings, name: &str) -> ThemeLook {
    if builtin_theme(name).is_some() {
        return builtin_look(name);
    }
    set.theme_looks.get(name).cloned().unwrap_or_default()
}

/// Port of Go `glowColor(set)`.
pub fn glow_color(set: &Settings) -> String {
    let c = theme_tokens_for(set, &set.theme)
        .get("stNeed")
        .cloned()
        .unwrap_or_default();
    if c.len() == 7 {
        format!("{c}a0")
    } else {
        c
    }
}

/// Port of Go `(t *tile) needLook()`, decoupled from `Tile` so `tile.rs` can call it directly.
pub fn apply_need_look(need: &str, set: &Settings, targets: &[Node], need_fx: &mut Vec<Option<Node>>) {
    for (i, n) in targets.iter().enumerate() {
        while need_fx.len() <= i {
            need_fx.push(None);
        }
        let needs_new = match &need_fx[i] {
            None => true,
            Some(fx) => fx.parent().as_ref() != Some(n),
        };
        if needs_new {
            let p = panel();
            n.insert(0, p.clone());
            need_fx[i] = Some(p);
        }
        let fx = need_fx[i].as_ref().unwrap();
        fx.clear();
        match need {
            "glow" => {
                n.shadow(24.0, 0.0, 0.0, glow_color(set));
            }
            "pulse" => {
                n.shadow(0.0, 0.0, 0.0, "#00000000");
                let bw = n.prop_f64("borderWidth").unwrap_or(0.0);
                let rad = n.prop_f64("radius").unwrap_or(0.0);
                let [r, g, b] = token_rgb_for(set, "stNeed");
                let [nr, ng, nb] = token_rgb_for(set, "needBg");
                fx.anchor(A {
                    left: px(bw),
                    top: px(bw),
                    right: px(bw),
                    bottom: px(bw),
                    ..A::default()
                });
                fx.add(
                    shader(FX::new(PULSE_FRAG).animate(true).uniforms([
                        ("tintR", r),
                        ("tintG", g),
                        ("tintB", b),
                        ("baseR", nr),
                        ("baseG", ng),
                        ("baseB", nb),
                        ("rad", rad - bw),
                        ("amp", 0.15),
                        ("u_fps", PULSE_FPS as f64),
                    ]))
                    .anchor(fill()),
                );
            }
            _ => {
                n.shadow(0.0, 0.0, 0.0, "#00000000");
            }
        }
    }
}

impl View {
    /// Port of Go `(v *View) applyLook(set Settings)`.
    pub fn apply_look(&mut self, set: Settings) {
        let l = theme_look_of(&set, &set.theme);
        self.look = l.clone();
        self.look_set = set.clone();
        let Some(body) = self.body.clone() else {
            return;
        };
        let mut bg = "$bg".to_string();
        if let Some(backdrop) = &self.backdrop {
            backdrop.clear();
            if let Some(b) = &l.background {
                match b.kind.as_str() {
                    "solid" => {
                        bg = format!("${}", b.color);
                    }
                    "gradient" | "dots" | "grid" => {
                        let (from, to, kind) = if b.kind == "gradient" {
                            (b.from.as_str(), b.to.as_str(), 1.0)
                        } else {
                            let k = if b.kind == "dots" { 2.0 } else { 3.0 };
                            ("bg", b.color.as_str(), k)
                        };
                        let [ar, ag, ab] = token_rgb_for(&set, from);
                        let [br, bgc, bb] = token_rgb_for(&set, to);
                        backdrop.add(
                            shader(FX::new(BACKGROUND_FRAG).uniforms([
                                ("aR", ar),
                                ("aG", ag),
                                ("aB", ab),
                                ("bR", br),
                                ("bG", bgc),
                                ("bB", bb),
                                ("kind", kind),
                                ("angle", b.angle),
                                ("spacing", b.spacing.max(MIN_PATTERN_SPACING)),
                            ]))
                            .anchor(fill()),
                        );
                    }
                    _ => {}
                }
            }
        }
        body.bg(bg);
        if let Some(overlay) = &self.overlay {
            overlay.clear();
            if let Some(e) = &l.effects {
                if e.scanlines > 0.0 || e.vignette > 0.0 {
                    overlay.add(
                        shader(FX::new(OVERLAY_FRAG).uniforms([
                            ("scan", e.scanlines),
                            ("vig", e.vignette),
                        ]))
                        .anchor(fill()),
                    );
                }
            }
        }
    }

    /// Port of Go `(v *View) needEffect() string`.
    pub fn need_effect(&self) -> &str {
        self.look
            .effects
            .as_ref()
            .map(|e| e.need.as_str())
            .unwrap_or("")
    }
}
