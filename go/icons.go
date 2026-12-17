package main

import (
	_ "embed"
	"encoding/base64"
	"math"
	"slices"
	"strings"
	"sync/atomic"
	"time"

	caution "github.com/nullentropy/caution"
)

//go:embed assets/fonts/Inter.ttf
var interFont []byte

//go:embed assets/fonts/JetBrainsMono.ttf
var monoFont []byte

//go:embed assets/fonts/Lucide.ttf
var iconFont []byte

//go:embed icon.png
var appIcon []byte

func fontURI(b []byte) string { return "data:font/ttf;base64," + base64.StdEncoding.EncodeToString(b) }

var (
	interURI = fontURI(interFont)
	monoURI  = fontURI(monoFont)
	iconURI  = fontURI(iconFont)
)

const (
	icLoader   = ""
	icHand     = ""
	icCheck    = ""
	icFail     = ""
	icPause    = ""
	icPlus     = ""
	icSearch   = ""
	icSparkles = ""
	icTerminal = ""
	icSettings = ""
	icFolder   = ""
	icBranch   = ""
	icLayers   = ""
	icTarget   = ""
	icAlert    = ""
	icSend     = ""
	icBack     = ""
	icBot      = ""
	icZap      = ""
	icCircle   = ""
	icSquare   = "\ue167"
	icPower    = "\ue140"
	icRetry    = "\ue148"
	icKeys     = "\ue284"
	icBroom    = "\ue666"
	icArchive  = "\ue041"
	icSliders  = "\ue29a"
	icPalette  = "\ue1dd"
	icClapper  = "\ue29b"
	icBrain    = "\ue3c6"
	icServer   = "\ue153"
	icHeadset  = "\ue5bd"
	icFilter   = "\ue460"
	icCopy     = "\ue09e"
	icRocket   = "\ue286"
)

func stateIcon(s State) string {
	switch s {
	case Working, Starting:
		return icLoader
	case NeedsYou:
		return icHand
	case Done:
		return icCheck
	case Failed:
		return icFail
	case Interrupted:
		return icRetry
	case Waiting:
		return icPause
	case Background:
		return icLayers
	}
	return icPause
}

func agentIcon(provider string) string {
	switch provider {
	case "codex":
		return icTerminal
	case "gemini":
		return icZap
	}
	return icSparkles
}

var operatorIcons = []struct{ name, glyph string }{
	{"rocket", icRocket}, {"ghost", "\ue20e"}, {"cat", "\ue38c"}, {"bird", "\ue3c5"},
	{"fish", "\ue3a6"}, {"rabbit", "\ue4f6"}, {"turtle", "\ue4f9"}, {"flame", "\ue0d2"},
	{"leaf", "\ue2de"}, {"anchor", "\ue03f"}, {"crown", "\ue1d6"}, {"star", "\ue176"},
	{"heart", "\ue0f2"}, {"moon", "\ue11e"}, {"gem", "\ue242"}, {"compass", "\ue09b"},
}

func operatorIconNames() []string {
	names := make([]string, len(operatorIcons))
	for i, c := range operatorIcons {
		names[i] = c.name
	}
	return names
}

func operatorGlyph(o Operator) string {
	return operatorIcons[max(slices.Index(operatorIconNames(), o.Icon), 0)].glyph
}

func sessionGlyph(set Settings, m Meta, ink string) (string, string) {
	if o, ok := set.operator(m.Operator); ok {
		return operatorGlyph(o), operatorInk(o)
	}
	return agentIcon(m.Provider), ink
}

const orbitFrag = `
vec2 orbitAt(float t, float k) {
  float w = 0.8975979;
  float ph = 2.0943951 * k;
  float th = 3.5903916 * t + 0.55 * sin(4.0 * w * t) + 0.4 * sin(w * t + ph) + ph;
  float v = 3.5903916 + 1.9747154 * cos(4.0 * w * t) + 0.3590392 * cos(w * t + ph);
  return vec2(th, v);
}

float stroke(vec2 q, vec2 a, vec2 b, float f) {
  vec2 e = mix(a, b, clamp(f, 0.0, 1.0)) - a;
  vec2 d = q - a;
  float h = clamp(dot(d, e) / max(dot(e, e), 1e-6), 0.0, 1.0);
  return f > 0.0 ? length(d - e * h) : 1e3;
}

float ink(float d, float hw, float em) {
  return clamp(0.5 - (d - hw) * em / 0.7, 0.0, 1.0);
}

vec4 effect(vec2 uv) {
  float em = min(u_res.x, u_res.y) - 4.0;
  float pop = sin(3.1415927 * clamp((prog - 0.62) / 0.38, 0.0, 1.0));
  vec2 p = (uv - 0.5) * u_res / (1.0 + 0.12 * pop * step(kind, 1.5));
  float s = 0.5 * min(u_res.x, u_res.y);
  // every rate below is a whole multiple of 2pi/7, so wrapping here is seamless and keeps sin() precise in long sessions
  float t = mod(u_clock + phase, 7.0);
  float w = 0.8975979;
  float d = length(p);
  float phi = atan(p.y, p.x);
  float ring = step(kind, 1.5);
  float gather = smoothstep(0.0, 0.5, prog);
  float spiral = smoothstep(0.0, 0.45, prog) * (1.0 - ring);
  float fade = 1.0 - smoothstep(0.3, 0.55, prog);
  float calm = 1.0 - smoothstep(0.0, 0.2, prog);
  float r = mix(s * (0.62 + 0.035 * sin(2.0 * w * t)), 0.418 * em, gather * ring) * pow(1.0 - spiral, 1.5);
  float g = (d - r) / 0.9;
  vec3 tint = vec3(tintR, tintG, tintB);
  vec3 kx = cross(vec3(0.57735), tint) * 0.2474;
  vec3 kd = vec3(dot(vec3(0.33333), tint)) * 0.0311 + tint * 0.9689;
  vec3 hue = smoothstep(0.05, 0.45, prog) * (vec3(toR, toG, toB) - tint);
  vec3 warm = clamp(kd + kx + hue, 0.0, 1.0);
  vec3 cool = clamp(kd - kx + hue, 0.0, 1.0);
  float a = 0.05 * exp(-g * g) * fade;
  vec3 col = tint * a;
  float laid = 0.0;
  for (int i = 0; i < 3; i++) {
    float k = float(i);
    vec2 o = orbitAt(t, k);
    float th = o.x + 5.0 * spiral * spiral;
    float lag = mod(th - phi, 6.28318);
    laid = max(laid, ring * smoothstep(0.0, 0.25, gather * 2.3 - lag));
    float tw = max(0.1 * s * exp(-lag * 0.9), 0.4);
    float e = (d - r) / tw;
    float tail = 0.8 * exp(-lag * 4.5 * (1.0 - 0.8 * gather * ring) / o.y) * exp(-e * e) * fade;
    vec2 q = p - r * vec2(cos(th), sin(th));
    float h = dot(q, q) / (s * s);
    float head = (exp(-h * 70.0) + 0.2 * exp(-h * 22.0)) * (1.0 - smoothstep(0.42, 0.55, prog));
    a += tail + head;
    col += mix(cool, warm, exp(-lag * 0.9)) * tail + warm * head;
    for (int j = 0; j < 2; j++) {
      float c = t / 0.7 + 0.5 * float(j) + 0.33333 * k;
      float age = fract(c);
      float n = mod(floor(c), 10.0);
      float rnd = fract(sin(n * 12.9898 + k * 78.233) * 43758.5453);
      float ts = t - age * 0.7;
      float sa = orbitAt(ts, k).x + (rnd - 0.5) * 0.6;
      float sr = s * (0.62 + 0.035 * sin(2.0 * w * ts) + age * (0.2 + 0.16 * rnd));
      vec2 sq = p - sr * vec2(cos(sa), sin(sa));
      float spark = 0.75 * (1.0 - age) * (1.0 - age) * exp(-dot(sq, sq) / (s * s) * 110.0) * calm;
      a += spark;
      col += warm * spark;
    }
    // comets k and k+1 are closest when this cosine is -1
    float cm = cos(w * t + 2.0943951 * k + 1.0471976);
    float mid = th + 1.0471976 + 0.3464102 * cm;
    vec2 m = p - r * vec2(cos(mid), sin(mid));
    vec2 am = abs(m) / s;
    float star = exp(-dot(am, am) * 220.0) + 0.45 * (exp(-am.x * 7.0 - am.y * am.y * 600.0) + exp(-am.y * 7.0 - am.x * am.x * 600.0));
    float glint = 0.6 * exp(-12.0 * (1.0 + cm)) * star * calm;
    a += glint;
    col += mix(warm, vec3(1.0), 0.3) * glint;
  }
  float alpha = clamp(a, 0.0, 1.0);
  col = min(col * (alpha / max(a, 0.0001)), vec3(alpha));
  if (prog <= 0.0) {
    return vec4(col, alpha);
  }
  vec2 f = vec2(p.x, -p.y) / em;
  float hw = 0.0417;
  float mark = ink(abs(length(f) - 0.418), hw, em) * max(laid, smoothstep(0.38, 0.5, prog)) * ring;
  float drawn = smoothstep(0.4, 0.82, prog);
  float lines;
  if (kind < 0.5) {
    vec2 l = vec2(-0.169, -0.001), v = vec2(-0.064, -0.106), rt = vec2(0.166, 0.124);
    float cut = 0.31;
    lines = min(stroke(f, l, v, drawn / cut), stroke(f, v, rt, (drawn - cut) / (1.0 - cut)));
  } else if (kind < 1.5) {
    float x = 0.1243;
    lines = min(stroke(f, vec2(-x, x), vec2(x, -x), drawn * 2.0), stroke(f, vec2(x, x), vec2(-x, -x), drawn * 2.0 - 1.0));
  } else {
    float b = clamp((prog - 0.42) / 0.58, 0.0, 1.0);
    float wave = abs(length(f) - 0.5 * sqrt(b)) / (0.02 + 0.08 * b);
    float core = dot(f, f) / (0.0004 + 0.03 * b);
    mark = (exp(-wave * wave) * 0.8 + exp(-core)) * (1.0 - b) * (1.0 - b) * step(0.001, b);
    lines = 1e3;
  }
  mark = max(mark, ink(lines, hw, em));
  vec3 to = vec3(toR, toG, toB);
  return vec4(to * mark + col * (1.0 - mark), mark + alpha * (1.0 - mark));
}`

const stillFrag = `vec4 effect(vec2 uv) { return src(uv); }`

const (
	landFor  = 560 * time.Millisecond
	landStep = 16 * time.Millisecond
)

var landKind = map[string]float64{icCheck: 0, icFail: 1, icHand: 2}

// while the orbit runs the label holds a hidden glyph so we don't end up having to slide anything
const noInk = "#00000000"

type stateMark struct {
	box, glyph, orbit *caution.Node
	after             func(time.Duration, func())
	size              float64
	shown, color      string
	tint              [3]float64
	landed            time.Time
	gen               int
	phase             float64
	rate              float64
}

var markCount atomic.Uint64

func newMark(set Settings, after func(time.Duration, func()), glyph string, size float64, color string) *stateMark {
	m := &stateMark{after: after, size: size, glyph: icon("", size, color).Anchor(caution.A{CenterX: px(0), CenterY: px(0)}),
		phase: math.Mod(float64(markCount.Add(1))*goldenTurn, 1) * 7, rate: 1}
	m.box = caution.Panel().W(size + 4).H(size + 4).Kids(m.glyph)
	m.set(set, glyph, color)
	return m
}

func (m *stateMark) landing() bool { return !m.landed.IsZero() }

func (m *stateMark) set(set Settings, glyph, color string) {
	from := m.shown
	m.shown = glyph
	switch _, lands := landKind[glyph]; {
	case glyph == icLoader:
		m.spin(set, color)
	case m.landing() && glyph == from && color == m.color:
	case lands && from == icLoader && m.orbit != nil && m.after != nil && !reduceMotion():
		m.land(set, glyph, color)
	default:
		m.still(glyph, color)
	}
}

func (m *stateMark) spin(set Settings, color string) {
	m.color = color
	m.glyph.SetText(icLoader).SetColor(noInk).FontSize(m.size)
	if m.orbit == nil {
		m.tint = markTint(set, color)
		m.orbit = caution.Shader(caution.FX{Frag: orbitFrag, Animate: true, Uniforms: m.uniforms(m.tint, m.tint, 0, 0)}).Anchor(fill())
		m.box.Add(m.orbit)
		return
	}
	if m.landing() {
		m.stop()
		m.tint = markTint(set, color)
		m.orbit.SetUniforms(m.uniforms(m.tint, m.tint, 0, 0))
		return
	}
	m.retint(set)
}

func (m *stateMark) land(set Settings, glyph, color string) {
	m.color = color
	m.landed = clock()
	m.gen++
	m.orbit.SetUniforms(m.uniforms(m.tint, markTint(set, color), landKind[glyph], 0))
	m.next()
}

func (m *stateMark) next() {
	gen := m.gen
	m.after(landStep, func() { m.step(gen) })
}

func (m *stateMark) step(gen int) {
	if gen != m.gen {
		return
	}
	p := float64(clock().Sub(m.landed)) / float64(landFor)
	if p >= 1 {
		m.still(m.shown, m.color)
		return
	}
	m.orbit.SetUniforms(map[string]float64{"prog": p})
	if b := (p - 0.42) / 0.58; landKind[m.shown] == 2 && b > 0 {
		m.glyph.SetText(m.shown).SetColor(m.color).FontSize(m.size * (0.5 + 0.5*overshoot(b)))
	}
	m.next()
}

func overshoot(x float64) float64 {
	x--
	return 1 + x*x*(2.7*x+1.7)
}

func (m *stateMark) stop() {
	m.landed = time.Time{}
	m.gen++
}

func (m *stateMark) still(glyph, color string) {
	m.stop()
	m.color = color
	if m.orbit != nil {
		m.orbit.Remove()
		m.orbit = nil
	}
	m.glyph.SetText(glyph).SetColor(color).FontSize(m.size)
}

func (m *stateMark) retint(set Settings) {
	if m.landing() {
		m.still(m.shown, m.color)
		return
	}
	if m.orbit == nil {
		return
	}
	if tint := markTint(set, m.color); tint != m.tint {
		m.tint = tint
		m.orbit.SetUniforms(m.uniforms(tint, tint, 0, 0))
	}
}

func markTint(set Settings, color string) [3]float64 {
	r, g, b := tokenRGB(set, strings.TrimPrefix(color, "$"))
	return [3]float64{r, g, b}
}

const goldenTurn = 0.6180339887

func (m *stateMark) uniforms(from, to [3]float64, kind, prog float64) map[string]float64 {
	u := orbitUniforms(from, to, kind, prog)
	u["phase"] = m.phase
	u["u_rate"] = m.rate
	u["u_rateEase"] = paceEase
	u["u_fps"] = motionFPS
	return u
}

func (m *stateMark) pace(rate float64) {
	if rate == m.rate {
		return
	}
	m.rate = rate
	if m.orbit != nil {
		m.orbit.SetUniform("u_rate", rate)
	}
}

func orbitUniforms(from, to [3]float64, kind, prog float64) map[string]float64 {
	return map[string]float64{"tintR": from[0], "tintG": from[1], "tintB": from[2],
		"toR": to[0], "toG": to[1], "toB": to[2], "kind": kind, "prog": prog}
}

const shimmerFrag = `
vec4 effect(vec2 uv) {
  vec4 c = src(uv);
  float x = mix(-60.0, u_w + 60.0, fract(u_time / 3.2));
  float d = (uv.x * u_res.x - x) / 28.0;
  float band = exp(-d * d);
  c.rgb = mix(c.rgb, vec3(u_r, u_g, u_b) * c.a, band * 0.55);
  return c;
}`

const pulseFrag = `
vec4 effect(vec2 uv) {
  vec2 p = uv * u_res;
  vec2 q = abs(p - 0.5 * u_res) - (0.5 * u_res - rad);
  float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - rad;
  float m = clamp(0.5 - d, 0.0, 1.0);
  float a = amp * (0.5 - 0.5 * cos(u_time * 1.5708));
  float n = fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715))));
  vec3 c = mix(vec3(baseR, baseG, baseB), vec3(tintR, tintG, tintB), a) + (n - 0.5) * 0.996 / 255.0;
  return vec4(c * m, m);
}`

type glint struct {
	n    *caution.Node
	on   bool
	w    float64
	tint [3]float64
}

func (g *glint) set(set Settings, text string, size float64, mono, on bool) {
	if on {
		w := textW(text, size, mono)
		var tint [3]float64
		tint[0], tint[1], tint[2] = tokenRGB(set, "accent")
		if !g.on || w != g.w || tint != g.tint {
			g.w, g.tint = w, tint
			g.n.Effect(caution.FX{Frag: shimmerFrag, Animate: true,
				Uniforms: map[string]float64{"u_w": w, "u_r": tint[0], "u_g": tint[1], "u_b": tint[2], "u_fps": motionFPS}})
		}
	} else if g.on {
		g.n.Effect(caution.FX{Frag: stillFrag})
	}
	g.on = on
}

func (g *glint) retint(set Settings) {
	if g.on {
		var tint [3]float64
		tint[0], tint[1], tint[2] = tokenRGB(set, "accent")
		if tint != g.tint {
			g.tint = tint
			g.n.Effect(caution.FX{Frag: shimmerFrag, Animate: true,
				Uniforms: map[string]float64{"u_w": g.w, "u_r": tint[0], "u_g": tint[1], "u_b": tint[2], "u_fps": motionFPS}})
		}
	}
}

func thinking(s Snapshot) bool { return s.State == Working && s.Activity == "Thinking" }
