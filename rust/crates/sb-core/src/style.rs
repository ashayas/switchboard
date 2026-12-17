//! Port of style.go: built-in themes, token lookup, colour helpers and the
//! needs-you chime. Settings-taking wrappers are added once core-A's Settings lands;
//! until then the functions take the custom theme map directly.

use base64::Engine;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

/// A theme: token name to "#rrggbb" or "#rrggbbaa".
pub type Tokens = BTreeMap<String, String>;

pub const BUILTIN_THEMES: [&str; 5] = ["Graphite", "Paper", "Phosphor", "Amber", "Gruvbox"];

pub const THEME_TABLE: &[(&str, &[(&str, &str)])] = &[
    ("Graphite", &[("bg", "#111317"), ("ink", "#e6e8ec"), ("inkDim", "#a0a6b1"), ("inkFaint", "#6c7380"), ("panel", "#1a1d23"), ("panelAlt", "#16191e"), ("panelInset", "#0e1013"), ("edge", "#2b3039"), ("edgeSoft", "#242830"), ("titlebar", "#16191e"), ("control", "#232730"), ("controlEdge", "#363c48"), ("accent", "#5b8cff"), ("stWork", "#5b8cff"), ("stNeed", "#f5a524"), ("stReady", "#3ecf8e"), ("stFail", "#f0525c"), ("stIdle", "#5d6470"), ("stBg", "#a78bfa"), ("phThink", "#4a5160"), ("phRead", "#3fa7c9"), ("phEdit", "#8b6cff"), ("phRun", "#5b8cff"), ("phTest", "#3ecf8e"), ("phNone", "#22262e"), ("workBg", "#1f2532"), ("hover", "#ffffff0a"), ("needBg", "#2a2114"), ("userBg", "#1f2633"), ("codeBg", "#0e1013"), ("diffAdd", "#3ecf8e"), ("diffAddBg", "#15291f"), ("diffDel", "#f0525c"), ("diffDelBg", "#2e171b")]),
    ("Paper", &[("bg", "#eef0f3"), ("ink", "#1a1d23"), ("inkDim", "#545c69"), ("inkFaint", "#8a919c"), ("panel", "#ffffff"), ("panelAlt", "#f7f8fa"), ("panelInset", "#f0f2f5"), ("edge", "#d6dae1"), ("edgeSoft", "#e4e7ec"), ("titlebar", "#f7f8fa"), ("control", "#f2f3f6"), ("controlEdge", "#c9ced7"), ("accent", "#2f6bff"), ("stWork", "#2f6bff"), ("stNeed", "#d98a00"), ("stReady", "#169c63"), ("stFail", "#d93644"), ("stIdle", "#9aa1ab"), ("stBg", "#7c4dff"), ("phThink", "#c3c8d0"), ("phRead", "#1f8fb5"), ("phEdit", "#7351f0"), ("phRun", "#2f6bff"), ("phTest", "#169c63"), ("phNone", "#e6e9ee"), ("workBg", "#f2f6ff"), ("hover", "#0000000a"), ("needBg", "#fff6e5"), ("userBg", "#eaf0ff"), ("codeBg", "#f0f2f5"), ("diffAdd", "#12804f"), ("diffAddBg", "#e2f5e9"), ("diffDel", "#c42f3c"), ("diffDelBg", "#fce6e8")]),
    ("Phosphor", &[("bg", "#050a06"), ("ink", "#9dffb0"), ("inkDim", "#5fc77a"), ("inkFaint", "#3a7a4b"), ("panel", "#0a140c"), ("panelAlt", "#08100a"), ("panelInset", "#040805"), ("edge", "#1d3a24"), ("edgeSoft", "#142a19"), ("titlebar", "#08100a"), ("control", "#0f2214"), ("controlEdge", "#2a5a35"), ("accent", "#23a24a"), ("stWork", "#5dff86"), ("stNeed", "#ffd23f"), ("stReady", "#8dffa8"), ("stFail", "#ff5f56"), ("stIdle", "#2f5f3b"), ("stBg", "#4dd2c4"), ("phThink", "#1f4a2a"), ("phRead", "#3fd0a0"), ("phEdit", "#b0ff5d"), ("phRun", "#5dff86"), ("phTest", "#8dffa8"), ("phNone", "#0d1a10"), ("workBg", "#102415"), ("hover", "#9dffb010"), ("needBg", "#1c1a07"), ("userBg", "#0d2112"), ("codeBg", "#040805"), ("diffAdd", "#8dffa8"), ("diffAddBg", "#0f2b16"), ("diffDel", "#ff7a6e"), ("diffDelBg", "#2b100d")]),
    ("Amber", &[("bg", "#0b0702"), ("ink", "#ffcf7a"), ("inkDim", "#c9953f"), ("inkFaint", "#7d5a22"), ("panel", "#150e04"), ("panelAlt", "#110b03"), ("panelInset", "#080501"), ("edge", "#3d2a0d"), ("edgeSoft", "#2c1e09"), ("titlebar", "#110b03"), ("control", "#22170a"), ("controlEdge", "#5a3e14"), ("accent", "#ffb347"), ("stWork", "#ffb347"), ("stNeed", "#ff6b3d"), ("stReady", "#ffe0a3"), ("stFail", "#ff4d3d"), ("stIdle", "#6a4c1c"), ("stBg", "#e8a0ff"), ("phThink", "#4a3410"), ("phRead", "#ffd27a"), ("phEdit", "#ff9f43"), ("phRun", "#ffb347"), ("phTest", "#ffe0a3"), ("phNone", "#1c1306"), ("workBg", "#251a09"), ("hover", "#ffcf7a10"), ("needBg", "#2a1206"), ("userBg", "#221607"), ("codeBg", "#080501"), ("diffAdd", "#d8e27a"), ("diffAddBg", "#1e1f08"), ("diffDel", "#ff6a4d"), ("diffDelBg", "#2e0f06")]),
    ("Gruvbox", &[("bg", "#1d2021"), ("ink", "#ebdbb2"), ("inkDim", "#bdae93"), ("inkFaint", "#928374"), ("panel", "#282828"), ("panelAlt", "#232425"), ("panelInset", "#171919"), ("edge", "#504945"), ("edgeSoft", "#3c3836"), ("titlebar", "#232425"), ("control", "#3c3836"), ("controlEdge", "#665c54"), ("accent", "#458588"), ("stWork", "#83a598"), ("stNeed", "#fabd2f"), ("stReady", "#b8bb26"), ("stFail", "#fb4934"), ("stIdle", "#7c6f64"), ("stBg", "#d3869b"), ("phThink", "#504945"), ("phRead", "#8ec07c"), ("phEdit", "#d3869b"), ("phRun", "#83a598"), ("phTest", "#b8bb26"), ("phNone", "#32302f"), ("workBg", "#26302f"), ("hover", "#ebdbb20a"), ("needBg", "#352a17"), ("userBg", "#32302f"), ("codeBg", "#171919"), ("diffAdd", "#b8bb26"), ("diffAddBg", "#2c3020"), ("diffDel", "#fb4934"), ("diffDelBg", "#3c2221")]),
];

/// The built-in themes by name.
pub fn themes() -> &'static HashMap<&'static str, Tokens> {
    static T: OnceLock<HashMap<&'static str, Tokens>> = OnceLock::new();
    T.get_or_init(|| {
        THEME_TABLE
            .iter()
            .map(|(n, kv)| (*n, kv.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()))
            .collect()
    })
}

pub fn builtin_theme(name: &str) -> Option<&'static Tokens> {
    themes().get(name)
}

/// Built-in theme names in order, then custom names sorted.
pub fn theme_names<'a, I: IntoIterator<Item = &'a String>>(custom: I) -> Vec<String> {
    let mut names: Vec<String> = BUILTIN_THEMES.iter().map(|s| s.to_string()).collect();
    let mut extra: Vec<String> = custom.into_iter().filter(|n| builtin_theme(n).is_none()).cloned().collect();
    extra.sort();
    names.extend(extra);
    names
}

/// The tokens of a theme. Custom themes saved before stBg and the diff tokens
/// existed get them filled in. Unknown names fall back to Graphite.
pub fn theme_tokens(custom: Option<&Tokens>, name: &str) -> Tokens {
    if let Some(t) = builtin_theme(name) {
        return t.clone();
    }
    if let Some(t) = custom {
        let has = |k: &str| t.get(k).is_some_and(|v| !v.is_empty());
        if has("stBg") && has("diffAdd") {
            return t.clone();
        }
        let get = |k: &str| t.get(k).cloned().unwrap_or_default();
        let mut out = Tokens::new();
        out.insert("stBg".into(), themes()["Graphite"]["stBg"].clone());
        out.insert("diffAdd".into(), get("stReady"));
        out.insert("diffDel".into(), get("stFail"));
        out.insert("diffAddBg".into(), mix_hex(&get("codeBg"), &get("stReady"), 0.16));
        out.insert("diffDelBg".into(), mix_hex(&get("codeBg"), &get("stFail"), 0.16));
        for (k, v) in t {
            out.insert(k.clone(), v.clone());
        }
        return out;
    }
    themes()["Graphite"].clone()
}

pub fn mix_hex(a: &str, b: &str, f: f64) -> String {
    let (ca, cb) = (hex_rgb(a), hex_rgb(b));
    let mut out = [0i64; 3];
    for i in 0..3 {
        out[i] = go_round((ca[i] * (1.0 - f) + cb[i] * f) * 255.0) as i64;
    }
    format!("#{:02x}{:02x}{:02x}", out[0], out[1], out[2])
}

/// Go's math.Round: half away from zero (same as f64::round).
pub fn go_round(x: f64) -> f64 {
    x.round()
}

/// "#rrggbb[aa]" to 0..1 RGB; anything shorter is white. Bad digits count as 0.
pub fn hex_rgb(h: &str) -> [f64; 3] {
    let h = h.to_lowercase();
    let b = h.as_bytes();
    if b.len() < 7 {
        return [1.0, 1.0, 1.0];
    }
    let mut v = [0.0; 3];
    for (i, out) in v.iter_mut().enumerate() {
        let mut x = 0i32;
        // Go ranges over runes of h[1+2i:3+2i]; non-ASCII bytes there only add 0.
        for c in String::from_utf8_lossy(&b[1 + 2 * i..3 + 2 * i]).chars() {
            x *= 16;
            match c {
                '0'..='9' => x += c as i32 - '0' as i32,
                'a'..='f' => x += c as i32 - 'a' as i32 + 10,
                _ => {}
            }
        }
        *out = x as f64 / 255.0;
    }
    v
}

/// Go `stateToken` (style.go): the theme token name for a session state.
pub fn state_token(s: crate::types::State) -> &'static str {
    use crate::types::State::*;
    match s {
        Working | Starting => "stWork",
        NeedsYou | Interrupted | Waiting => "stNeed",
        Done => "stReady",
        Failed => "stFail",
        Background => "stBg",
        Ended => "stIdle",
    }
}

/// The RGB of a token in the named theme.
pub fn token_rgb(custom: Option<&Tokens>, theme: &str, tok: &str) -> [f64; 3] {
    hex_rgb(theme_tokens(custom, theme).get(tok).map(String::as_str).unwrap_or(""))
}

/// Go's %q for the strings we format (close to JSON string quoting).
pub fn go_quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

pub const PULSE_FPS: u32 = 12;
pub const MOTION_FPS: u32 = 30;

pub const BAR_FRAG: &str = "
vec4 effect(vec2 uv) {
  float x = 0.5 - 0.5 * cos(u_time * 1.884956);
  float d = uv.x - x;
  float h = exp(-d * d * 60.0);
  vec3 tint = vec3(tintR, tintG, tintB);
  float a = 0.55 + 0.45 * h;
  return vec4(tint * a, a);
}";

#[derive(Clone, Copy, Debug)]
pub struct Tone {
    pub hz: f64,
    pub sec: f64,
}

/// The needs-you chime as a data: URL.
pub fn sound_need() -> &'static str {
    static S: OnceLock<String> = OnceLock::new();
    S.get_or_init(|| synth(&[Tone { hz: 392.0, sec: 0.32 }, Tone { hz: 523.25, sec: 0.55 }], 0.10))
}

/// Renders tones to a 16-bit mono 44.1 kHz WAV data: URL.
pub fn synth(tones: &[Tone], vol: f64) -> String {
    const RATE: f64 = 44100.0;
    let mut pcm: Vec<i16> = Vec::new();
    for t in tones {
        let n = (t.sec * RATE) as i64;
        for i in 0..n {
            let env = (i as f64 / (RATE * 0.02)).min(1.0) * (-4.0 * i as f64 / n as f64).exp();
            let mut v = 0.0;
            if t.hz > 0.0 {
                let ph = 2.0 * std::f64::consts::PI * t.hz * i as f64 / RATE;
                v = (ph.sin() + 0.08 * (2.0 * ph).sin()) * env * vol;
            }
            pcm.push((v * 32767.0) as i16);
        }
    }
    let mut b: Vec<u8> = Vec::with_capacity(44 + pcm.len() * 2);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + pcm.len() as u32 * 2).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&44100u32.to_le_bytes());
    b.extend_from_slice(&(44100u32 * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(pcm.len() as u32 * 2).to_le_bytes());
    for s in pcm {
        b.extend_from_slice(&s.to_le_bytes());
    }
    format!("data:audio/wav;base64,{}", base64::engine::general_purpose::STANDARD.encode(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_theme_has_every_token() {
        for n in BUILTIN_THEMES {
            assert_eq!(themes()[n].len(), 34, "{n}");
            for k in themes()["Graphite"].keys() {
                assert!(themes()[n].contains_key(k), "{n} lacks {k}");
            }
        }
    }

    #[test]
    fn hex_and_mix() {
        assert_eq!(hex_rgb("#ff0000"), [1.0, 0.0, 0.0]);
        assert_eq!(hex_rgb("#fff"), [1.0, 1.0, 1.0]);
        assert_eq!(mix_hex("#000000", "#ffffff", 0.5), "#808080");
        assert_eq!(mix_hex("#0e1013", "#3ecf8e", 0.16), "#162f27");
    }

    #[test]
    fn old_custom_themes_get_new_tokens() {
        let mut t = Tokens::new();
        t.insert("stReady".into(), "#00ff00".into());
        t.insert("stFail".into(), "#ff0000".into());
        t.insert("codeBg".into(), "#000000".into());
        let got = theme_tokens(Some(&t), "Mine");
        assert_eq!(got["diffAdd"], "#00ff00");
        assert_eq!(got["stBg"], themes()["Graphite"]["stBg"]);
        assert_eq!(got["diffAddBg"], "#002900");
        assert_eq!(theme_tokens(None, "Nope"), themes()["Graphite"].clone());
        let names = theme_names([&"Zed".to_string(), &"Paper".to_string(), &"Abc".to_string()]);
        assert_eq!(names[5..], ["Abc".to_string(), "Zed".to_string()]);
    }

    #[test]
    fn the_chime_is_a_wav() {
        let s = sound_need();
        assert!(s.starts_with("data:audio/wav;base64,UklGR"));
    }
}

// ---- Theme files: pure parts of theme_tools.go and look.go (claimed by core-C so
// gallery can live in sb-core; sb-mcp's theme tools call these).

use regex::Regex;
use serde_json::{Map, Value};

/// What each colour token paints.
pub fn token_roles() -> &'static BTreeMap<&'static str, &'static str> {
    static R: OnceLock<BTreeMap<&'static str, &'static str>> = OnceLock::new();
    R.get_or_init(|| {
        [
            ("bg", "window background"), ("ink", "main text"), ("inkDim", "secondary text"), ("inkFaint", "hints and labels"),
            ("panel", "tiles and bars"), ("panelAlt", "side list and status bar"), ("panelInset", "inset fields"),
            ("edge", "strong borders"), ("edgeSoft", "dividers"), ("titlebar", "header bar"),
            ("control", "buttons and selected rows"), ("controlEdge", "button borders"), ("accent", "primary buttons and links"),
            ("stWork", "working state"), ("stNeed", "needs-you state"), ("stReady", "done state"), ("stFail", "failed state"), ("stIdle", "idle state"), ("stBg", "waiting on background work"),
            ("phThink", "activity strip: thinking"), ("phRead", "activity strip: reading"), ("phEdit", "activity strip: editing"),
            ("phRun", "activity strip: running commands"), ("phTest", "activity strip: testing"), ("phNone", "activity strip: nothing"),
            ("workBg", "working tile fill"), ("hover", "hover tint, usually translucent"), ("needBg", "needs-you card fill"),
            ("userBg", "your messages and the open session's row"), ("codeBg", "code blocks"),
            ("diffAdd", "added lines in diffs"), ("diffAddBg", "added line fill in diffs"), ("diffDel", "removed lines in diffs"), ("diffDelBg", "removed line fill in diffs"),
        ]
        .into_iter()
        .collect()
    })
}

fn is_token(s: &str) -> bool {
    token_roles().contains_key(s)
}

fn hex_color() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^#([0-9a-fA-F]{6}|[0-9a-fA-F]{8})$").unwrap())
}


pub use crate::types::{ThemeBackground, ThemeEffects, ThemeLook};

impl ThemeLook {
    /// The `background` and `effects` fields of a theme file.
    pub fn file_fields(&self) -> (Option<Value>, Option<Value>) {
        let bg = self.background.as_ref().map(|b| {
            let mut m = Map::new();
            m.insert("type".into(), b.kind.clone().into());
            match b.kind.as_str() {
                "solid" => {
                    m.insert("color".into(), b.color.clone().into());
                }
                "gradient" => {
                    m.insert("from".into(), b.from.clone().into());
                    m.insert("to".into(), b.to.clone().into());
                    m.insert("angle".into(), json_num(b.angle));
                }
                _ => {
                    m.insert("color".into(), b.color.clone().into());
                    m.insert("spacing".into(), json_num(b.spacing));
                }
            }
            Value::Object(m)
        });
        let fx = self.effects.as_ref().map(|e| {
            let need = if e.need.is_empty() { "none".to_string() } else { e.need.clone() };
            serde_json::json!({"need": need, "scanlines": json_num(e.scanlines), "vignette": json_num(e.vignette)})
        });
        (bg, fx)
    }
}

/// A JSON number that prints like Go's float64 (integers without ".0").
pub fn json_num(f: f64) -> Value {
    if f.fract() == 0.0 && f.abs() < 1e15 {
        Value::from(f as i64)
    } else {
        Value::from(f)
    }
}

pub const PATTERN_SPACING: f64 = 24.0;
pub const MIN_PATTERN_SPACING: f64 = 8.0;
pub const MAX_PATTERN_SPACING: f64 = 96.0;
pub const BACKGROUND_TYPES: [&str; 4] = ["solid", "gradient", "dots", "grid"];
pub const NEED_EFFECTS: [&str; 3] = ["none", "glow", "pulse"];

pub fn builtin_look(name: &str) -> ThemeLook {
    let fx = |need: &str, s: f64, v: f64| ThemeLook {
        background: None,
        effects: Some(ThemeEffects { need: need.into(), scanlines: s, vignette: v }),
    };
    match name {
        "Graphite" => fx("glow", 0.0, 0.0),
        "Phosphor" | "Amber" => fx("", 0.5, 0.6),
        _ => ThemeLook::default(),
    }
}

/// Go's fmt.Sprint of a decoded JSON value.
pub fn go_sprint(v: &Value) -> String {
    match v {
        Value::Null => "<nil>".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => go_float(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => s.clone(),
        Value::Array(a) => format!("[{}]", a.iter().map(go_sprint).collect::<Vec<_>>().join(" ")),
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            format!("map[{}]", keys.iter().map(|k| format!("{k}:{}", go_sprint(&m[*k]))).collect::<Vec<_>>().join(" "))
        }
    }
}

/// Go's %v / %g for a float64: shortest repr, exponent form when exp < -4 or >= 21.
pub fn go_float(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "+Inf".into() } else { "-Inf".into() };
    }
    if f == 0.0 {
        return "0".into();
    }
    let exp = f.abs().log10().floor() as i32;
    if !(-4..21).contains(&exp) {
        let s = format!("{f:e}"); // e.g. 1e21, 1.5e-5
        let (m, e) = s.split_once('e').unwrap();
        let e: i32 = e.parse().unwrap();
        return format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs());
    }
    let s = format!("{f}");
    s
}

fn some_value(v: Option<&Value>) -> Option<&Value> {
    v.filter(|v| !v.is_null())
}

/// look.go's parseLook: validates a theme file's background and effects.
pub fn parse_look(background: Option<&Value>, effects: Option<&Value>) -> (ThemeLook, Vec<String>) {
    let mut l = ThemeLook::default();
    let mut bad: Vec<String> = Vec::new();
    fn token(bad: &mut Vec<String>, field: &str, m: &Map<String, Value>, k: &str, def: &str) -> String {
        let Some(v) = m.get(k) else { return def.into() };
        let s = v.as_str().unwrap_or("");
        if !is_token(s) {
            bad.push(format!("{field}.{k}: {} is not a color token", go_quote(&go_sprint(v))));
        }
        s.into()
    }
    #[allow(clippy::too_many_arguments)]
    fn number(bad: &mut Vec<String>, field: &str, m: &Map<String, Value>, k: &str, lo: f64, hi: f64, def: f64) -> f64 {
        let Some(v) = m.get(k) else { return def };
        let f = v.as_f64();
        match f {
            Some(f) if !f.is_nan() && f >= lo && f <= hi => f,
            _ => {
                bad.push(format!("{field}.{k}: {} is not a number from {} to {}", go_sprint(v), go_float(lo), go_float(hi)));
                f.unwrap_or(0.0)
            }
        }
    }
    fn known(bad: &mut Vec<String>, field: &str, m: &Map<String, Value>, keys: &[&str]) {
        for k in m.keys() {
            if !keys.contains(&k.as_str()) {
                bad.push(format!("{field}: unknown field {k}"));
            }
        }
    }
    if let Some(background) = some_value(background) {
        match background.as_object() {
            None => bad.push("background: must be an object".into()),
            Some(m) => {
                let kind = m.get("type").and_then(Value::as_str).unwrap_or("").to_string();
                let mut b = ThemeBackground { kind: kind.clone(), ..Default::default() };
                match kind.as_str() {
                    "solid" => {
                        known(&mut bad, "background", m, &["type", "color"]);
                        b.color = token(&mut bad, "background", m, "color", "bg");
                    }
                    "gradient" => {
                        known(&mut bad, "background", m, &["type", "from", "to", "angle"]);
                        b.from = token(&mut bad, "background", m, "from", "bg");
                        b.to = token(&mut bad, "background", m, "to", "panel");
                        b.angle = number(&mut bad, "background", m, "angle", 0.0, 360.0, 180.0);
                    }
                    "dots" | "grid" => {
                        known(&mut bad, "background", m, &["type", "color", "spacing"]);
                        b.color = token(&mut bad, "background", m, "color", "edgeSoft");
                        b.spacing = number(&mut bad, "background", m, "spacing", MIN_PATTERN_SPACING, MAX_PATTERN_SPACING, PATTERN_SPACING);
                    }
                    _ => bad.push(format!("background.type: {} is not one of {}", go_quote(&kind), BACKGROUND_TYPES.join(", "))),
                }
                l.background = Some(b);
            }
        }
    }
    if let Some(effects) = some_value(effects) {
        match effects.as_object() {
            None => bad.push("effects: must be an object".into()),
            Some(m) => {
                known(&mut bad, "effects", m, &["need", "scanlines", "vignette"]);
                let mut e = ThemeEffects { need: "none".into(), ..Default::default() };
                if let Some(v) = m.get("need") {
                    e.need = v.as_str().unwrap_or("").into();
                    if !NEED_EFFECTS.contains(&e.need.as_str()) {
                        bad.push(format!("effects.need: {} is not one of {}", go_quote(&go_sprint(v)), NEED_EFFECTS.join(", ")));
                    }
                }
                e.scanlines = number(&mut bad, "effects", m, "scanlines", 0.0, 1.0, 0.0);
                e.vignette = number(&mut bad, "effects", m, "vignette", 0.0, 1.0, 0.0);
                if e.need == "none" {
                    e.need.clear();
                }
                if e != ThemeEffects::default() {
                    l.effects = Some(e);
                }
            }
        }
    }
    bad.sort();
    (l, bad)
}

/// The theme-related part of Settings: current theme, custom themes and their looks.
/// A view so these functions work before and after core-A's Settings lands.
#[derive(Clone, Copy, Debug)]
pub struct ThemeSet<'a> {
    pub theme: &'a str,
    pub themes: &'a BTreeMap<String, Tokens>,
    pub looks: &'a BTreeMap<String, ThemeLook>,
}

impl<'a> ThemeSet<'a> {
    pub fn names(&self) -> Vec<String> {
        theme_names(self.themes.keys())
    }
    pub fn tokens(&self, name: &str) -> Tokens {
        theme_tokens(self.themes.get(name), name)
    }
    pub fn look_of(&self, name: &str) -> ThemeLook {
        if builtin_theme(name).is_some() {
            return builtin_look(name);
        }
        self.looks.get(name).cloned().unwrap_or_default()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThemeDef {
    pub name: String,
    pub tokens: Tokens,
    pub look: ThemeLook,
}

pub fn build_theme(
    set: ThemeSet,
    title: &str,
    base: &str,
    colors: &Map<String, Value>,
    background: Option<&Value>,
    effects: Option<&Value>,
) -> Result<ThemeDef, String> {
    let title = title.trim();
    if title.is_empty() {
        return Err("a name is required".into());
    }
    if BUILTIN_THEMES.contains(&title) {
        return Err(format!("{title} is a built-in theme; pick another name"));
    }
    let mut base = base.trim();
    if base.is_empty() {
        base = set.theme;
    }
    if !set.names().iter().any(|n| n == base) {
        return Err(format!("no theme called {base}"));
    }
    let mut out = set.tokens(base);
    let mut bad = Vec::new();
    for (k, c) in colors {
        let s = c.as_str().unwrap_or("");
        if !is_token(k) {
            bad.push(format!("unknown token {k}"));
        } else if !hex_color().is_match(s) {
            bad.push(format!("{k}: {} is not #rrggbb or #rrggbbaa", go_quote(&go_sprint(c))));
        } else {
            out.insert(k.clone(), s.to_lowercase());
        }
    }
    let (look, look_bad) = parse_look(background, effects);
    bad.extend(look_bad);
    if !bad.is_empty() {
        bad.sort();
        return Err(bad.join("; "));
    }
    Ok(ThemeDef { name: title.into(), tokens: out, look })
}

/// Decodes a theme file and builds the theme. Errors read like Go's.
pub fn parse_theme_file(set: ThemeSet, data: &[u8]) -> Result<ThemeDef, String> {
    let v: Value = serde_json::from_slice(data).map_err(|e| format!("not a theme file: {e}"))?;
    let Some(m) = v.as_object() else {
        return Err("not a theme file: json: cannot unmarshal into a theme file".into());
    };
    let str_field = |k: &str| -> Result<String, String> {
        match m.get(k) {
            None | Some(Value::Null) => Ok(String::new()),
            Some(Value::String(s)) => Ok(s.clone()),
            Some(_) => Err(format!("not a theme file: json: cannot unmarshal into field {k} of type string")),
        }
    };
    let name = str_field("name")?;
    let base = str_field("base")?;
    let colors = match m.get("colors") {
        None | Some(Value::Null) => return Err("not a theme file: it has no \"colors\"".into()),
        Some(Value::Object(c)) => c,
        Some(_) => return Err("not a theme file: json: cannot unmarshal into field colors of type map".into()),
    };
    build_theme(set, &name, &base, colors, m.get("background"), m.get("effects"))
}

/// A theme as a theme file (pretty JSON).
pub fn export_theme(set: ThemeSet, title: &str) -> Result<String, String> {
    if !set.names().iter().any(|n| n == title) {
        return Err(format!("no theme called {title}"));
    }
    let mut colors = Map::new();
    for (k, c) in set.tokens(title) {
        if is_token(&k) {
            colors.insert(k, c.into());
        }
    }
    let mut f = Map::new();
    f.insert("name".into(), title.into());
    f.insert("colors".into(), Value::Object(colors));
    let (bg, fx) = set.look_of(title).file_fields();
    if let Some(bg) = bg {
        f.insert("background".into(), bg);
    }
    if let Some(fx) = fx {
        f.insert("effects".into(), fx);
    }
    // Go's struct order: name, base, colors, background, effects.
    let mut s = String::from("{\n");
    let order = ["name", "colors", "background", "effects"];
    let parts: Vec<String> = order
        .iter()
        .filter_map(|k| f.get(*k).map(|v| (k, v)))
        .map(|(k, v)| {
            let body = serde_json::to_string_pretty(v).unwrap().replace('\n', "\n  ");
            format!("  \"{k}\": {body}")
        })
        .collect();
    s.push_str(&parts.join(",\n"));
    s.push_str("\n}");
    Ok(s)
}

#[cfg(test)]
mod theme_file_tests {
    use super::*;

    fn empty_set() -> (BTreeMap<String, Tokens>, BTreeMap<String, ThemeLook>) {
        (BTreeMap::new(), BTreeMap::new())
    }

    #[test]
    fn a_theme_file_round_trips() {
        let (t, l) = empty_set();
        let set = ThemeSet { theme: "Graphite", themes: &t, looks: &l };
        let def = parse_theme_file(
            set,
            br##"{"name":" Mine ","base":"Amber","colors":{"bg":"#ABCDEF"},"background":{"type":"gradient","angle":90},"effects":{"need":"pulse"}}"##,
        )
        .unwrap();
        assert_eq!(def.name, "Mine");
        assert_eq!(def.tokens["bg"], "#abcdef");
        assert_eq!(def.tokens["ink"], themes()["Amber"]["ink"]);
        let bg = def.look.background.clone().unwrap();
        assert_eq!((bg.from.as_str(), bg.to.as_str(), bg.angle), ("bg", "panel", 90.0));
        assert_eq!(def.look.effects.clone().unwrap().need, "pulse");

        let mut t2 = BTreeMap::new();
        t2.insert("Mine".to_string(), def.tokens.clone());
        let mut l2 = BTreeMap::new();
        l2.insert("Mine".to_string(), def.look.clone());
        let set2 = ThemeSet { theme: "Mine", themes: &t2, looks: &l2 };
        let file = export_theme(set2, "Mine").unwrap();
        assert!(file.starts_with("{\n  \"name\": \"Mine\",\n  \"colors\": {\n    \"accent\""), "{file}");
        let back = parse_theme_file(set, file.as_bytes()).unwrap();
        assert_eq!(back, def);
    }

    #[test]
    fn bad_theme_files_say_what_is_wrong() {
        let (t, l) = empty_set();
        let set = ThemeSet { theme: "Graphite", themes: &t, looks: &l };
        assert_eq!(parse_theme_file(set, br#"{"name":"x"}"#).unwrap_err(), "not a theme file: it has no \"colors\"");
        assert_eq!(parse_theme_file(set, br#"{"name":"Paper","colors":{}}"#).unwrap_err(), "Paper is a built-in theme; pick another name");
        assert_eq!(parse_theme_file(set, br#"{"name":"x","base":"Nope","colors":{}}"#).unwrap_err(), "no theme called Nope");
        let err = parse_theme_file(
            set,
            br##"{"name":"x","colors":{"glow":"#000000","bg":"red","ink":5},"background":{"type":"dots","spacing":200,"x":1},"effects":{"need":"wiggle","vignette":2}}"##,
        )
        .unwrap_err();
        assert_eq!(
            err,
            "background.spacing: 200 is not a number from 8 to 96; background: unknown field x; bg: \"red\" is not #rrggbb or #rrggbbaa; effects.need: \"wiggle\" is not one of none, glow, pulse; effects.vignette: 2 is not a number from 0 to 1; ink: \"5\" is not #rrggbb or #rrggbbaa; unknown token glow"
        );
    }

    #[test]
    fn go_float_formats_like_go() {
        assert_eq!(go_float(0.5), "0.5");
        assert_eq!(go_float(200.0), "200");
        assert_eq!(go_float(1e21), "1e+21");
        assert_eq!(go_float(0.00001), "1e-05");
    }

    #[test]
    fn state_tokens_match_go() {
        use crate::types::State::*;
        assert_eq!(state_token(Working), "stWork");
        assert_eq!(state_token(Starting), "stWork");
        assert_eq!(state_token(NeedsYou), "stNeed");
        assert_eq!(state_token(Interrupted), "stNeed");
        assert_eq!(state_token(Waiting), "stNeed");
        assert_eq!(state_token(Done), "stReady");
        assert_eq!(state_token(Failed), "stFail");
        assert_eq!(state_token(Background), "stBg");
        assert_eq!(state_token(Ended), "stIdle");
    }
}
