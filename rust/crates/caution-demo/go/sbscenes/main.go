// sbscenes renders the caution widgets Switchboard uses that caution's own
// cmd/goldens scenes do not cover, one scene per run, to a headless 2x PNG
// through native.Run's shot mode. It is the Go side of the "sb-*" parity
// scenes; crates/caution-demo renders the same trees from Rust.
//
//	go run ./sbscenes -scene sb-overlay -shot out/sb-overlay.png
//
// Themes are cmd/goldens' Midnight tokens, viewport 1000x700 like the goldens.
package main

import (
	"bytes"
	"encoding/base64"
	"flag"
	"fmt"
	"image"
	"image/color"
	"image/png"
	"os"

	"github.com/nullentropy/caution"
	"github.com/nullentropy/caution/native"
)

var midnight = map[string]string{
	"bg": "#16181d", "ink": "#e8eaf0", "inkDim": "#9aa3b2", "inkFaint": "#6b7280",
	"panel": "#262b33", "panelAlt": "#20252c", "panelInset": "#1b1f26",
	"edge": "#3a4150", "edgeSoft": "#333a46", "titlebar": "#2e343e",
	"control": "#2e343e", "controlEdge": "#4a5262", "accent": "#4f8cff",
}

type scene struct {
	build   func(s *caution.Session) *caution.Node
	metrics map[string]float64
}

var scenes = map[string]scene{
	"sb-chrome":   {chromeScene, nil},
	"sb-overlay":  {overlayScene, nil},
	"sb-fx":       {fxScene, nil},
	"sb-termgrid": {termScene, nil},
	"sb-compact":  {compactScene, caution.MetricsCompact},
}

func px(v float64) *float64 { return caution.Px(v) }

func fill() caution.A { return caution.A{Left: px(0), Right: px(0), Top: px(0), Bottom: px(0)} }

func header(title string) *caution.Node {
	return caution.Panel().Dock("top").H(52).Bg("$panelAlt").Kids(
		caution.Label(title).FontSize(16).Weight(600).
			Anchor(caution.A{Left: px(18), CenterY: px(0)}),
	)
}

// checker is a deterministic 64x48 test image (gradient + checker), as a data: URI.
func checker() string {
	img := image.NewRGBA(image.Rect(0, 0, 64, 48))
	for y := 0; y < 48; y++ {
		for x := 0; x < 64; x++ {
			c := color.RGBA{uint8(x * 4), uint8(y * 5), 160, 255}
			if (x/8+y/8)%2 == 0 {
				c.B = 60
			}
			img.SetRGBA(x, y, c)
		}
	}
	var b bytes.Buffer
	_ = png.Encode(&b, img)
	return "data:image/png;base64," + base64.StdEncoding.EncodeToString(b.Bytes())
}

// chrome: Glass hit layers with HoverFill, IconButton, Align start/end, Image (fixed size and FitContain), Grid, Select, Checkbox, Progress.
func chromeScene(_ *caution.Session) *caution.Node {
	src := checker()
	row := func(name, sub string) *caution.Node {
		return caution.Panel().H(56).Bg("$panel").Radius(8).Border("$edgeSoft", 1).Kids(
			caution.VStack().Gap(4).Anchor(caution.A{Left: px(14), CenterY: px(0)}).Kids(
				caution.Label(name).Weight(600),
				caution.Label(sub).Color("$inkDim").FontSize(12),
			),
			caution.Glass().HoverFill("#ffffff10").Anchor(fill()).Tip(name),
			caution.IconButton(caution.IconTrash, "Delete").Anchor(caution.A{Right: px(10), CenterY: px(0)}),
		)
	}
	left := caution.VStack().Gap(10).Align(caution.AlignStretch).Anchor(caution.A{Left: px(16), Top: px(14), Right: px(16)}).Kids(
		caution.Label("Rows").FontSize(15).Weight(600),
		row("fix-login-redirect", "heart-of-gold / fix-login-redirect"),
		row("billing-api", "milliways / payment-webhooks"),
		caution.HStack().Gap(8).Align(caution.AlignStart).Kids(
			caution.Label("start").Color("$inkDim"), caution.Button("Allow").Primary(), caution.Button("Deny"),
		),
		caution.HStack().Gap(8).Align(caution.AlignEnd).Kids(
			caution.Label("end").Color("$inkDim").FontSize(20), caution.Checkbox("Always", true), caution.Progress(0.37).W(120),
		),
		caution.Select([]string{"Claude", "Codex", "Gemini"}, 1).W(180),
	)
	right := caution.Grid([]caution.GridCol{{Px: 160}, {Weight: 1}}).ColGap(12).RowGap(12).
		Anchor(caution.A{Left: px(16), Top: px(14), Right: px(16)}).Kids(
		caution.Label("Image 64x48").Color("$inkDim"),
		caution.Image(src).W(64).H(48),
		caution.Label("FitContain 200x80").Color("$inkDim"),
		caution.Panel().W(200).H(80).Bg("$panelInset").Border("$edge", 1).Kids(
			caution.Image(src).Fit(caution.FitContain).Anchor(fill()),
		),
	)
	return caution.DockPanel().Kids(
		header("caution parity - switchboard chrome"),
		caution.Panel().Dock("fill").Kids(
			caution.Panel().W(440).Bg("$panel").Radius(10).Border("$edgeSoft", 1).
				Anchor(caution.A{Left: px(16), Top: px(12), Bottom: px(16)}).Kids(left),
			caution.Panel().Bg("$panelInset").Radius(10).Border("$edgeSoft", 1).
				Anchor(caution.A{Left: px(472), Top: px(12), Right: px(16), Bottom: px(16)}).Kids(right),
		),
	)
}

// overlay: page content, a panel covered by a Veil, and a Dialog (CardSize, as Switchboard's showDialog uses) with TextField, Textarea, Checkbox and buttons.
func overlayScene(_ *caution.Session) *caution.Node {
	page := caution.VStack().Gap(10).Align(caution.AlignStretch).Anchor(caution.A{Left: px(24), Top: px(20), Right: px(24)})
	for i := 0; i < 8; i++ {
		page.Add(caution.Panel().H(40).Bg("$panel").Radius(8).Kids(
			caution.Label(fmt.Sprintf("session %d  ·  working", i+1)).Anchor(caution.A{Left: px(12), CenterY: px(0)}),
		))
	}
	dlg := caution.Dialog("New session").Kids(
		caution.VStack().Gap(10).Anchor(caution.A{Left: px(16), Top: px(12), Right: px(16)}).Kids(
			caution.Label("Folder").Color("$inkDim"),
			caution.TextField("~/src/heart-of-gold").W(380),
			caution.Label("Prompt").Color("$inkDim"),
			caution.Textarea("Fix the redirect so only paths on our own host are allowed.").Rows(3),
			caution.Checkbox("Start in a new worktree", true),
			caution.HStack().Gap(8).Kids(caution.Button("Start").Primary().W(96), caution.Button("Cancel").W(96)),
		),
	).CardSize(440, 340)
	veiled := caution.Panel().W(300).H(120).Bg("$panel").Radius(10).Border("$edgeSoft", 1).
		Anchor(caution.A{Right: px(24), Top: px(20)}).Kids(
		caution.Label("under a Veil").FontSize(15).Weight(600).Anchor(caution.A{Left: px(14), Top: px(14)}),
		caution.Button("Hidden").Anchor(caution.A{Left: px(14), Bottom: px(14)}),
		caution.Veil(),
	)
	page.Anchor(caution.A{Left: px(24), Top: px(20), Right: px(348)})
	return caution.DockPanel().Kids(
		header("caution parity - veil and dialog"),
		caution.Panel().Dock("fill").Kids(page, veiled, dlg),
	)
}

const gradFrag = `
vec4 effect(vec2 uv) {
  vec3 a = vec3(aR, aG, aB);
  vec3 b = vec3(bR, bG, bB);
  return vec4(mix(a, b, uv.x), 1.0);
}`

const stripeFrag = `
vec4 effect(vec2 uv) {
  vec2 p = uv * u_res;
  float m = step(0.5, fract((p.x + p.y) / 16.0));
  return vec4(mix(vec3(0.15, 0.17, 0.22), vec3(0.31, 0.55, 1.0), m), 1.0);
}`

const vignetteFrag = `
vec4 effect(vec2 uv) {
  vec4 c = src(uv);
  float d = distance(uv, vec2(0.5));
  return vec4(c.rgb * (1.0 - vig * d * d * 2.0), c.a);
}`

const stillFrag = `vec4 effect(vec2 uv) { return src(uv); }`

// fx: static Shader nodes (uniform gradient, procedural stripes) and node Effects (passthrough, vignette). No Animate, so the shot is deterministic.
func fxScene(_ *caution.Session) *caution.Node {
	box := func(title string, n *caution.Node) *caution.Node {
		return caution.VStack().Gap(6).Kids(
			caution.Label(title).Color("$inkDim"),
			caution.Panel().W(420).H(160).Radius(10).Border("$edgeSoft", 1).Kids(n.Anchor(fill())),
		)
	}
	card := func() *caution.Node {
		return caution.Panel().Bg("$panel").Kids(
			caution.Label("Effect over a panel").FontSize(18).Weight(600).Anchor(caution.A{Left: px(16), Top: px(16)}),
			caution.Button("Answer").Primary().Anchor(caution.A{Right: px(16), Bottom: px(16)}),
		)
	}
	return caution.DockPanel().Kids(
		header("caution parity - shaders and effects"),
		caution.Panel().Dock("fill").Kids(
			caution.Grid([]caution.GridCol{{Weight: 1}, {Weight: 1}}).ColGap(16).RowGap(16).
				Anchor(caution.A{Left: px(24), Top: px(20), Right: px(24)}).Kids(
				box("Shader: uniform gradient", caution.Shader(caution.FX{Frag: gradFrag, Uniforms: map[string]float64{
					"aR": 0.31, "aG": 0.55, "aB": 1.0, "bR": 0.95, "bG": 0.35, "bB": 0.4}})),
				box("Effect: passthrough", card().Effect(caution.FX{Frag: stillFrag})),
				box("Shader: stripes", caution.Shader(caution.FX{Frag: stripeFrag})),
				box("Effect: vignette", card().Effect(caution.FX{Frag: vignetteFrag, Uniforms: map[string]float64{"vig": 1.2}})),
			),
		),
	)
}

// termgrid: a TermGrid with coloured runs, attributes, underline styles and a block cursor.
func termScene(_ *caution.Session) *caution.Node {
	lines := map[int][]caution.TermRun{
		0: {{X: 0, Text: "$ ", Fg: "#4f8cff", Bold: true}, {X: 2, Text: "go test ./internal/auth/..."}},
		1: {{X: 0, Text: "ok  ", Fg: "#22c55e"}, {X: 4, Text: "example.com/internal/auth  0.412s"}},
		2: {{X: 0, Text: "FAIL", Fg: "#ef4444", Bold: true}, {X: 5, Text: "TestSafeRedirect", Under: true, UnderStyle: caution.UnderCurly, UnderColor: "#ef4444"}},
		3: {{X: 0, Text: "bold", Bold: true}, {X: 5, Text: "italic", Italic: true}, {X: 12, Text: "faint", Faint: true}, {X: 18, Text: "strike", Strike: true}},
		4: {{X: 0, Text: " inverse ", Fg: "#16181d", Bg: "#e8eaf0"}, {X: 10, Text: "double", Under: true, UnderStyle: caution.UnderDouble}, {X: 17, Text: "dotted", Under: true, UnderStyle: caution.UnderDotted}, {X: 24, Text: "dashed", Under: true, UnderStyle: caution.UnderDashed}},
		5: {{X: 0, Text: "wide: 漢字 ✓ → λ", Fg: "#f59e0b"}},
		6: {{X: 0, Text: "$ ", Fg: "#4f8cff", Bold: true}},
	}
	grid := caution.TermGrid().TermColors("#e8eaf0", "#0f1115").SetTermLines(lines).
		SetTermCursor(caution.TermCursor{X: 2, Y: 6, Visible: true, Shape: caution.CursorBlock})
	return caution.DockPanel().Kids(
		header("caution parity - terminal grid"),
		caution.Panel().Dock("fill").Kids(
			caution.Panel().Radius(10).Border("$edgeSoft", 1).Anchor(caution.A{Left: px(16), Top: px(12), Right: px(16), Bottom: px(16)}).
				Kids(grid.Anchor(fill())),
		),
	)
}

// compact: the controls Switchboard draws, under caution.MetricsCompact.
func compactScene(_ *caution.Session) *caution.Node {
	return caution.DockPanel().Kids(
		header("caution parity - compact metrics"),
		caution.Panel().Dock("fill").Kids(
			caution.VStack().Gap(10).Anchor(caution.A{Left: px(16), Top: px(14), Right: px(16)}).Kids(
				caution.HStack().Gap(8).Kids(caution.Button("Send").Primary(), caution.Button("Cancel"), caution.IconButton(caution.IconTrash, "Delete")),
				caution.Checkbox("Ask first", true),
				caution.Radio([]string{"Default", "Plan", "Auto"}, 0),
				caution.Select([]string{"Opus", "Sonnet"}, 0).W(180),
				caution.TextField("compact text field").W(300),
				caution.Textarea("compact\ntextarea").Rows(2),
				caution.Progress(0.74).W(300),
				caution.RichText(
					caution.Span{Text: "Rich ", Bold: true},
					caution.Span{Text: "text ", Color: "$accent"},
					caution.Span{Text: "mono", Mono: true},
				),
			),
		),
	)
}

func main() {
	name := flag.String("scene", "", "scene to render")
	shot := flag.String("shot", "", "output PNG (2x)")
	w := flag.Int("w", 1000, "viewport width, logical px")
	h := flag.Int("h", 700, "viewport height, logical px")
	settle := flag.Float64("settle", 1200, "ms before capture")
	list := flag.Bool("list", false, "print scene names")
	flag.Parse()
	if *list {
		for n := range scenes {
			fmt.Println(n)
		}
		return
	}
	sc, ok := scenes[*name]
	if !ok || *shot == "" {
		fmt.Fprintln(os.Stderr, "sbscenes: need -scene (one of -list) and -shot")
		os.Exit(2)
	}
	mount := func(s *caution.Session) *caution.Node {
		s.SetTheme(midnight)
		if sc.metrics != nil {
			s.SetMetrics(sc.metrics)
		}
		s.SetTitle("parity - " + *name)
		return sc.build(s)
	}
	if err := native.Run(mount, native.Options{Title: "parity", W: *w, H: *h, Shot: *shot, SettleMs: *settle}); err != nil {
		fmt.Fprintln(os.Stderr, "sbscenes:", err)
		os.Exit(1)
	}
}
