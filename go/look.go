package main

import (
	"cmp"
	"fmt"
	"math"
	"slices"
	"sort"
	"strings"

	caution "github.com/nullentropy/caution"
)

type themeBackground struct {
	Type    string  `json:"type"`
	Color   string  `json:"color,omitempty"`
	From    string  `json:"from,omitempty"`
	To      string  `json:"to,omitempty"`
	Angle   float64 `json:"angle,omitempty"`
	Spacing float64 `json:"spacing,omitempty"`
}

type themeEffects struct {
	Need      string  `json:"need,omitempty"`
	Scanlines float64 `json:"scanlines,omitempty"`
	Vignette  float64 `json:"vignette,omitempty"`
}

type themeLook struct {
	Background *themeBackground `json:"background,omitempty"`
	Effects    *themeEffects    `json:"effects,omitempty"`
}

func (l themeLook) empty() bool { return l.Background == nil && l.Effects == nil }

var builtinLooks = map[string]themeLook{
	"Graphite": {Effects: &themeEffects{Need: "glow"}},
	"Phosphor": {Effects: &themeEffects{Scanlines: 0.5, Vignette: 0.6}},
	"Amber":    {Effects: &themeEffects{Scanlines: 0.5, Vignette: 0.6}},
}

func themeLookOf(set Settings, name string) themeLook {
	if themes[name] != nil {
		return builtinLooks[name]
	}
	return set.ThemeLooks[name]
}

const (
	patternSpacing    = 24.0
	minPatternSpacing = 8.0
	maxPatternSpacing = 96.0
)

var backgroundTypes = []string{"solid", "gradient", "dots", "grid"}
var needEffects = []string{"none", "glow", "pulse"}

func parseLook(background, effects any) (themeLook, []string) {
	var l themeLook
	var bad []string
	token := func(field string, m map[string]any, k, def string) string {
		v, ok := m[k]
		if !ok {
			return def
		}
		s, _ := v.(string)
		if tokenRoles[s] == "" {
			bad = append(bad, fmt.Sprintf("%s.%s: %q is not a color token", field, k, fmt.Sprint(v)))
		}
		return s
	}
	number := func(field string, m map[string]any, k string, lo, hi, def float64) float64 {
		v, ok := m[k]
		if !ok {
			return def
		}
		f, isNum := v.(float64)
		if !isNum || math.IsNaN(f) || f < lo || f > hi {
			bad = append(bad, fmt.Sprintf("%s.%s: %v is not a number from %g to %g", field, k, v, lo, hi))
		}
		return f
	}
	known := func(field string, m map[string]any, keys ...string) {
		for k := range m {
			if !slices.Contains(keys, k) {
				bad = append(bad, fmt.Sprintf("%s: unknown field %s", field, k))
			}
		}
	}
	if background != nil {
		m, ok := background.(map[string]any)
		if !ok {
			bad = append(bad, "background: must be an object")
		} else {
			kind, _ := m["type"].(string)
			b := &themeBackground{Type: kind}
			switch kind {
			case "solid":
				known("background", m, "type", "color")
				b.Color = token("background", m, "color", "bg")
			case "gradient":
				known("background", m, "type", "from", "to", "angle")
				b.From = token("background", m, "from", "bg")
				b.To = token("background", m, "to", "panel")
				b.Angle = number("background", m, "angle", 0, 360, 180)
			case "dots", "grid":
				known("background", m, "type", "color", "spacing")
				b.Color = token("background", m, "color", "edgeSoft")
				b.Spacing = number("background", m, "spacing", minPatternSpacing, maxPatternSpacing, patternSpacing)
			default:
				bad = append(bad, fmt.Sprintf("background.type: %q is not one of %s", kind, strings.Join(backgroundTypes, ", ")))
			}
			l.Background = b
		}
	}
	if effects != nil {
		m, ok := effects.(map[string]any)
		if !ok {
			bad = append(bad, "effects: must be an object")
		} else {
			known("effects", m, "need", "scanlines", "vignette")
			e := &themeEffects{Need: "none"}
			if v, ok := m["need"]; ok {
				e.Need, _ = v.(string)
				if !slices.Contains(needEffects, e.Need) {
					bad = append(bad, fmt.Sprintf("effects.need: %q is not one of %s", fmt.Sprint(v), strings.Join(needEffects, ", ")))
				}
			}
			e.Scanlines = number("effects", m, "scanlines", 0, 1, 0)
			e.Vignette = number("effects", m, "vignette", 0, 1, 0)
			if e.Need == "none" {
				e.Need = ""
			}
			if *e != (themeEffects{}) {
				l.Effects = e
			}
		}
	}
	sort.Strings(bad)
	return l, bad
}

func (l themeLook) fileFields() (background, effects any) {
	if b := l.Background; b != nil {
		m := map[string]any{"type": b.Type}
		switch b.Type {
		case "solid":
			m["color"] = b.Color
		case "gradient":
			m["from"], m["to"], m["angle"] = b.From, b.To, b.Angle
		default:
			m["color"], m["spacing"] = b.Color, b.Spacing
		}
		background = m
	}
	if e := l.Effects; e != nil {
		effects = map[string]any{"need": cmp.Or(e.Need, "none"), "scanlines": e.Scanlines, "vignette": e.Vignette}
	}
	return
}

const backgroundFrag = `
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
}`

const overlayFrag = `
vec4 effect(vec2 uv) {
  vec2 p = uv * u_res;
  float line = mod(floor(p.y), 3.0) < 1.0 ? 1.0 : 0.0;
  float s = scan * 0.3 * line;
  vec2 c = (uv - 0.5) * vec2(u_res.x / max(u_res.y, 1.0), 1.0);
  float v = vig * 0.75 * smoothstep(0.35, 1.1, length(c) * 1.2);
  float a = 1.0 - (1.0 - s) * (1.0 - v);
  return vec4(0.0, 0.0, 0.0, a);
}`

func (v *View) applyLook(set Settings) {
	l := themeLookOf(set, set.Theme)
	v.look, v.lookSet = l, set
	if v.body == nil {
		return
	}
	bg := "$bg"
	v.backdrop.Clear()
	if b := l.Background; b != nil {
		switch b.Type {
		case "solid":
			bg = "$" + b.Color
		case "gradient", "dots", "grid":
			from, to, kind := b.From, b.To, 1.0
			if b.Type != "gradient" {
				from, to, kind = "bg", b.Color, map[string]float64{"dots": 2, "grid": 3}[b.Type]
			}
			ar, ag, ab := tokenRGB(set, from)
			br, bgc, bb := tokenRGB(set, to)
			v.backdrop.Add(caution.Shader(caution.FX{Frag: backgroundFrag, Uniforms: map[string]float64{
				"aR": ar, "aG": ag, "aB": ab, "bR": br, "bG": bgc, "bB": bb,
				"kind": kind, "angle": b.Angle, "spacing": max(b.Spacing, minPatternSpacing)}}).Anchor(fill()))
		}
	}
	v.body.Bg(bg)
	v.overlay.Clear()
	if e := l.Effects; e != nil && (e.Scanlines > 0 || e.Vignette > 0) {
		v.overlay.Add(caution.Shader(caution.FX{Frag: overlayFrag, Uniforms: map[string]float64{
			"scan": e.Scanlines, "vig": e.Vignette}}).Anchor(fill()))
	}
}

func (v *View) needEffect() string {
	if e := v.look.Effects; e != nil {
		return e.Need
	}
	return ""
}

func (t *tile) needLook() {
	need := t.v.needEffect()
	for i, n := range t.targets {
		for len(t.needFX) <= i {
			t.needFX = append(t.needFX, nil)
		}
		if t.needFX[i] == nil || t.needFX[i].Parent() != n {
			t.needFX[i] = caution.Panel()
			n.Insert(0, t.needFX[i])
		}
		fx := t.needFX[i]
		fx.Clear()
		switch need {
		case "glow":
			n.Shadow(24, 0, 0, glowColor(t.v.lookSet))
		case "pulse":
			n.Shadow(0, 0, 0, "#00000000")
			bw, _ := n.Prop("borderWidth").(float64)
			rad, _ := n.Prop("radius").(float64)
			r, g, b := tokenRGB(t.v.lookSet, "stNeed")
			nr, ng, nb := tokenRGB(t.v.lookSet, "needBg")
			fx.Anchor(caution.A{Left: px(bw), Top: px(bw), Right: px(bw), Bottom: px(bw)})
			fx.Add(caution.Shader(caution.FX{Frag: pulseFrag, Animate: true, Uniforms: map[string]float64{
				"tintR": r, "tintG": g, "tintB": b, "baseR": nr, "baseG": ng, "baseB": nb, "rad": rad - bw, "amp": 0.15, "u_fps": pulseFPS}}).Anchor(fill()))
		default:
			n.Shadow(0, 0, 0, "#00000000")
		}
	}
}

func glowColor(set Settings) string {
	c := themeTokens(set, set.Theme)["stNeed"]
	if len(c) == 7 {
		return c + "a0"
	}
	return c
}
