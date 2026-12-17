package main

import (
	"fmt"
	"math"
	"strings"
	"time"

	caution "github.com/nullentropy/caution"

	"switchboard/platform"
)

const (
	tourBubbleW   = 380.0
	tourPad       = 20.0
	tourLineH     = 19.0
	tourBodyPx    = 13.0
	tourGap       = 16.0
	tourEdge      = 12.0
	tourCell      = 5.0
	tourRing      = 6.0
	tourSettle    = 180 * time.Millisecond
	tourWait      = 600 * time.Millisecond
	tourBadge     = "Sample sessions. Nothing here is real."
	tourFade      = 200 * time.Millisecond
	tourDip       = 160 * time.Millisecond
	tourLand      = 140 * time.Millisecond
	tourFrame     = 16 * time.Millisecond
	tourWalkMax   = 170.0
	tourWalkRise  = 30.0
	tourWalkSpeed = 0.3
	tourStride    = 110 * time.Millisecond
	tourDim       = 0.62
	tourDark      = 0.93
)

type tourRect struct{ x, y, w, h float64 }

type tourStep struct {
	title, body  string
	width        float64
	pose         string
	place, align string
	anchor       int
	setup        func(sv *View)
	targets      func(sv *View) []*caution.Node
}

func tourSteps() []tourStep {
	return []tourStep{
		{
			title: "Welcome to Switchboard",
			body:  "Switchboard runs lots of coding agents at once. It isn't quite an editor or a chat app, so let me show you around. I'll use some made-up sessions.",
			pose:  "sit", place: "center",
		},
		{
			title: "The wall",
			body:  "Every agent you start gets a tile here.",
			pose:  "sit", place: "inside", align: "end", anchor: -1,
			targets: func(sv *View) []*caution.Node { return []*caution.Node{sv.field} },
		},
		{
			title: "Sessions",
			body:  "Each tile is one agent working in one folder. A glance tells you who's busy and who's stuck.",
			pose:  "sit", place: "inside", align: "end", anchor: -1,
			targets: func(sv *View) []*caution.Node { return sv.sectionNodes("work", "fail") },
		},
		{
			title: "The dispatcher",
			body:  "Tell the dispatcher what you want and it starts and steers agents for you. " + modKey("L") + " gets you here.",
			pose:  "stand", place: "above", align: "center", anchor: -1,
			targets: func(sv *View) []*caution.Node { return []*caution.Node{sv.dMsg, sv.console} },
		},
		{
			title: "Needs you",
			body:  "Agents wait here when they have a question or want permission. A allows, D denies, and " + modKey("J") + " jumps to the next one.",
			pose:  "stand", place: "below", align: "start", anchor: 0,
			targets: func(sv *View) []*caution.Node {
				out := sv.sectionNodes("need")
				if n := sv.stats["need"]; n != nil && n.Parent() != nil {
					out = append(out, n.Parent())
				}
				return out
			},
		},
		{
			title: "Questions",
			width: 320,
			body:  "When an agent asks you something, it looks like this. Pick an answer or write your own.",
			pose:  "sit", place: "right", align: "center", anchor: 0,
			setup: func(sv *View) {
				if a := sv.sampleAgent("sso-callback"); a != nil {
					sv.showFocus(a)
				}
			},
			targets: func(sv *View) []*caution.Node { return dialogTarget(sv) },
		},
		{
			title: "Goals",
			body:  "Bigger jobs get split across several agents under one goal. Click it to see just that work.",
			pose:  "sit", place: "below", align: "start", anchor: 0,
			setup: func(sv *View) { sv.filterGoal("Ship SSO") },
			targets: func(sv *View) []*caution.Node {
				if c := sv.goalChips["open|Ship SSO"]; c != nil {
					return []*caution.Node{c.node}
				}
				return nil
			},
		},
		{
			title: "Focus view",
			body:  "Click a tile to open it. J and K flip between sessions, and Esc goes back.",
			pose:  "sit", place: "right", align: "center", anchor: 0,
			setup: func(sv *View) {
				if a := sv.sampleAgent("billing-api"); a != nil {
					sv.showFocus(a)
				}
			},
			targets: func(sv *View) []*caution.Node {
				var out []*caution.Node
				if sv.railList != nil && sv.railList.Parent() != nil && sv.railList.Parent().Parent() != nil {
					out = append(out, sv.railList.Parent().Parent())
				}
				if sv.focus != nil {
					out = append(out, sv.focus.top)
				}
				return out
			},
		},
		{
			title: "Cleaning up",
			body:  "The broom puts away finished sessions. If you want one back, it's in " + modKey("K") + ".",
			pose:  "sit", place: "below", align: "end", anchor: 0,
			targets: func(sv *View) []*caution.Node { return []*caution.Node{sv.cleanBtn} },
		},
		{
			title: "That's it",
			body:  modKey("K") + " finds everything else, and ? lists the shortcuts.",
			pose:  "curl", place: "right", align: "center", anchor: 0,
			setup:   func(sv *View) { sv.openPalette() },
			targets: func(sv *View) []*caution.Node { return dialogTarget(sv) },
		},
	}
}

func modKey(k string) string { return platform.ModLabel + k }

type tour struct {
	v                *View
	layer, holder    *caution.Node
	shade, badge     *caution.Node
	bubble, bean     *caution.Node
	next             *caution.Node
	hub              *Hub
	sv               *View
	steps            []tourStep
	step, gen        int
	art              map[string]string
	pose, face       string
	stop             chan struct{}
	bubbleW, bubbleH float64
	cur              []tourRect
	deep             float64
	bx, by           float64
	hopping          bool
	zs               []*tourZ
	zNext, zCount    int
}

type tourZ struct {
	node   *caution.Node
	age    int
	size   float64
	sx, sy float64
}

func (v *View) startTour() {
	if v.tour != nil || v.sample {
		return
	}
	v.closeDialog()
	t := &tour{v: v, steps: tourSteps(), art: bean.art(v.set), face: "R", stop: make(chan struct{})}
	for k, rows := range map[string][]string{"nap0": beanCurl(false), "nap1": beanCurl(true)} {
		rows = noZ(rows)
		t.art[k+"R"] = pixelArt(v.set, bean, rows)
		t.art[k+"L"] = pixelArt(v.set, bean, mirror(rows))
	}
	v.tour = t
	urls := make([]string, 0, len(t.art))
	for _, u := range t.art {
		urls = append(urls, u)
	}
	v.s.Preload(urls...)
	t.holder = caution.Panel().Anchor(fill())
	t.shade = caution.Shader(caution.FX{Frag: tourFrag, Uniforms: t.uniforms(nil)}).Anchor(fill())
	t.bean = caution.Image("").W(15 * tourCell).H(10 * tourCell).FadeIn(tourFade)
	t.layer = caution.Panel().Anchor(fill()).Kids(
		t.holder,
		t.shade,
		caution.Glass().Anchor(fill()).OnPick(func(_, _ float64, _ *caution.Node) {}),
	)
	v.top.Add(t.layer)
	v.syncIdle()
	go t.animate()
	t.show(0, true)
}

func noZ(rows []string) []string {
	out := make([]string, len(rows))
	for i, r := range rows {
		out[i] = strings.ReplaceAll(r, ".", " ")
	}
	return out
}

func (t *tour) end() {
	v := t.v
	if v.tour != t {
		return
	}
	v.tour = nil
	close(t.stop)
	t.gen++
	if t.sv != nil {
		t.hub.detach(t.sv)
	}
	layer := t.layer
	layer.FadeOut(tourFade)
	v.later()(2*tourFade, layer.Remove)
	if v.focus != nil {
		v.closeFocus()
	}
	v.focusCommand()
	v.syncIdle()
	go v.hub.save()
}

func (t *tour) goTo(i int) {
	if i < 0 {
		return
	}
	if i >= len(t.steps) {
		t.end()
		return
	}
	t.show(i, true)
}

func (t *tour) ensureSample() {
	if t.sv != nil {
		return
	}
	t.hub = sampleHub(t.v.set)
	t.sv = &View{s: t.v.s, hub: t.hub, tiles: map[*Agent]*tile{}, set: t.hub.Settings(), dState0: -1, native: t.v.native, sample: true}
	t.holder.Add(t.sv.build().Anchor(fill()))
	t.hub.attach(t.sv)
}

func (t *tour) show(i int, smooth bool) {
	t.step = i
	t.gen++
	gen := t.gen
	st := t.steps[i]
	if old := t.bubble; old != nil {
		t.bubble = nil
		if smooth {
			old.FadeOut(tourFade)
			t.v.later()(2*tourFade, old.Remove)
		} else {
			old.Remove()
		}
	}
	setup := func() {
		if gen != t.gen {
			return
		}
		if i > 0 {
			t.ensureSample()
			sv := t.sv
			sv.closeDialog()
			sv.closeFocus()
			if sv.goal != "" {
				sv.filterGoal(sv.goal)
			}
			if st.setup != nil {
				st.setup(sv)
			}
		}
		t.drawBadge(t.sv != nil)
		t.drawBubble(st)
		if st.targets == nil || t.sv == nil {
			t.arrive(st, nil, gen, smooth)
			return
		}
		t.v.later()(tourSettle, func() {
			if gen == t.gen && t.v.tour == t {
				t.measure(st, gen, smooth)
			}
		})
	}
	if !smooth || t.bean.Parent() == nil {
		setup()
		return
	}
	t.hopping = true
	t.setFrame("crouch")
	from := t.deep
	t.tween(gen, tourDip, func(p float64) {
		t.deep = from + (tourDark-from)*ease(p)
		t.shade.SetUniforms(t.uniforms(t.cur))
	}, setup)
}

func (t *tour) measure(st tourStep, gen int, smooth bool) {
	nodes := st.targets(t.sv)
	rects := make([]tourRect, len(nodes))
	got := make([]bool, len(nodes))
	left := len(nodes)
	done := false
	finish := func() {
		if done || gen != t.gen || t.v.tour != t {
			return
		}
		done = true
		var out []tourRect
		for k, ok := range got {
			if ok && rects[k].w > 0 && rects[k].h > 0 {
				out = append(out, rects[k])
			}
		}
		t.arrive(st, out, gen, smooth)
	}
	for k, n := range nodes {
		if n == nil {
			left--
			continue
		}
		k, n := k, n
		n.Bounds(func(x, y, w, h float64) {
			if dw, dh, ok := cardSize(n); ok {
				x, y, w, h = x+(w-dw)/2, y+(h-dh)/2, dw, dh
			}
			rects[k], got[k] = tourRect{x, y, w, h}, true
			if left--; left <= 0 {
				finish()
			}
		})
	}
	if left <= 0 {
		finish()
	}
	t.v.later()(tourWait, finish)
}

func (t *tour) arrive(st tourStep, rects []tourRect, gen int, smooth bool) {
	x, y := t.placeBubble(st, rects)
	beanW, beanH := 15*tourCell, 10*tourCell
	tx, ty := x+t.bubbleW-24-beanW, y-beanH+1
	bubble := t.bubble.Anchor(caution.A{Left: px(x), Top: px(y)})
	show := func() {
		if gen == t.gen && bubble.Parent() == nil {
			t.layer.Add(bubble.FadeIn(tourFade))
			t.next.Focus()
		}
	}
	if !smooth || t.bean.Parent() == nil {
		t.cur, t.deep = rects, tourDim
		t.shade.SetUniforms(t.uniforms(rects))
		if smooth {
			t.tween(gen, tourFade, func(p float64) {
				t.deep = tourDim * ease(p)
				t.shade.SetUniforms(t.uniforms(t.cur))
			}, nil)
		}
		t.bx, t.by = tx, ty
		t.placeBean()
		if t.bean.Parent() == nil {
			t.layer.Add(t.bean)
		}
		t.hopping = false
		t.setFrame(t.frame(0))
		show()
		return
	}
	from, deep, to := t.cur, t.deep, rects
	if len(from) == 0 {
		from = tourDots(to)
	}
	if len(to) == 0 {
		to = tourDots(from)
	}
	x0, y0 := t.bx, t.by
	dist := math.Hypot(tx-x0, ty-y0)
	lift := min(40+dist*0.25, 180)
	if tx < x0-1 {
		t.face = "L"
	} else if tx > x0+1 {
		t.face = "R"
	}
	land := func() {
		t.cur = rects
		t.shade.SetUniforms(t.uniforms(rects))
		show()
		if gen == t.gen {
			t.hopping = false
			t.setFrame(t.frame(0))
		}
	}
	if dist < tourWalkMax && math.Abs(ty-y0) < tourWalkRise {
		d := time.Duration(max(dist/tourWalkSpeed, 260)) * time.Millisecond
		t.tween(gen, d, func(p float64) {
			e := ease(p)
			t.cur = tourLerp(from, to, e)
			t.deep = deep + (tourDim-deep)*e
			t.shade.SetUniforms(t.uniforms(t.cur))
			t.bx = x0 + (tx-x0)*p
			t.by = y0 + (ty-y0)*p
			t.placeBean()
			t.setFrame(fmt.Sprintf("walk%d", int(p*float64(d)/float64(tourStride))%4))
			if p >= 0.55 {
				show()
			}
		}, land)
		return
	}
	d := time.Duration(min(380+dist*0.6, 820)) * time.Millisecond
	t.setFrame("launch")
	t.tween(gen, d, func(p float64) {
		e := ease(p)
		t.cur = tourLerp(from, to, e)
		t.deep = deep + (tourDim-deep)*e
		t.shade.SetUniforms(t.uniforms(t.cur))
		t.bx = x0 + (tx-x0)*p
		t.by = y0 + (ty-y0)*p - lift*4*p*(1-p)
		t.placeBean()
		switch {
		case p < 0.15:
			t.setFrame("launch")
		case p < 0.45:
			t.setFrame("rise")
		case p < 0.6:
			t.setFrame("level")
		default:
			t.setFrame("fall")
		}
		if p >= 0.55 {
			show()
		}
	}, func() {
		t.cur = rects
		t.shade.SetUniforms(t.uniforms(rects))
		t.setFrame("crouch")
		show()
		t.v.later()(tourLand, func() {
			if gen == t.gen {
				t.hopping = false
				t.setFrame(t.frame(0))
			}
		})
	})
}

func (t *tour) placeBean() {
	t.bean.Anchor(caution.A{Left: px(t.bx), Top: px(t.by)})
}

func (t *tour) setFrame(name string) {
	if len(name) > 0 && name[len(name)-1] != 'R' && name[len(name)-1] != 'L' {
		name += t.face
	}
	t.bean.SetSrc(t.art[name])
}

func (t *tour) tween(gen int, d time.Duration, step func(p float64), done func()) {
	start := time.Now()
	fin := make(chan struct{})
	over := false
	go func() {
		tk := time.NewTicker(tourFrame)
		defer tk.Stop()
		for {
			select {
			case <-t.stop:
				return
			case <-t.v.s.Done():
				return
			case <-fin:
				return
			case <-tk.C:
				t.v.s.Update(func() {
					if over {
						return
					}
					if gen != t.gen || t.v.tour != t {
						over = true
						close(fin)
						return
					}
					p := min(1, float64(time.Since(start))/float64(d))
					step(p)
					if p >= 1 {
						over = true
						close(fin)
						if done != nil {
							done()
						}
					}
				})
			}
		}
	}()
}

func tourDots(rs []tourRect) []tourRect {
	out := make([]tourRect, len(rs))
	for k, r := range rs {
		out[k] = tourRect{r.x + r.w/2, r.y + r.h/2, 0, 0}
	}
	return out
}

func ease(p float64) float64 { return p * p * (3 - 2*p) }

func tourLerp(a, b []tourRect, p float64) []tourRect {
	n := max(len(a), len(b))
	out := make([]tourRect, n)
	for k := range out {
		r, s := a[min(k, len(a)-1)], b[min(k, len(b)-1)]
		out[k] = tourRect{r.x + (s.x-r.x)*p, r.y + (s.y-r.y)*p, r.w + (s.w-r.w)*p, r.h + (s.h-r.h)*p}
	}
	return out
}

func (t *tour) resized(w, h float64) {
	if t.sv != nil {
		t.sv.resized(w, h)
	}
	t.show(t.step, false)
}

func cardSize(n *caution.Node) (float64, float64, bool) {
	w, ok1 := n.Prop("cardWidth").(float64)
	h, ok2 := n.Prop("cardHeight").(float64)
	return w, h, ok1 && ok2
}

func dialogTarget(sv *View) []*caution.Node {
	if sv.dialog == nil {
		return nil
	}
	return []*caution.Node{sv.dialog}
}

func (v *View) sectionNodes(keys ...string) []*caution.Node {
	var out []*caution.Node
	for _, k := range keys {
		for _, s := range v.sections {
			if s.key == k && s.shown && s.node.Parent() != nil {
				out = append(out, s.node)
			}
		}
	}
	return out
}

func (v *View) sampleAgent(title string) *Agent {
	for _, a := range v.hub.Agents() {
		if a.Snapshot().Meta.Title == title {
			return a
		}
	}
	return nil
}

func (t *tour) drawBadge(on bool) {
	if on == (t.badge != nil) {
		return
	}
	if !on {
		t.badge.Remove()
		t.badge = nil
		return
	}
	w := textW(tourBadge, 12, false)*1.05 + 28
	t.badge = caution.Panel().W(w).H(26).Radius(13).Bg("$stNeed").FadeIn(tourFade).
		Anchor(caution.A{CenterX: px(0), Top: px(t.v.headerH(false) + 8)}).Kids(
		caution.Label(tourBadge).FontSize(12).Weight(600).Color("$bg").Anchor(caution.A{CenterX: px(0), CenterY: px(0)}))
	t.layer.Add(t.badge)
}

func (t *tour) drawBubble(st tourStep) {
	w := tourBubbleW
	if st.width > 0 {
		w = st.width
	}
	lines := wrapLines(st.body, tourBodyPx, (w-2*tourPad)*1.12)
	kids := []*caution.Node{
		caution.Label(st.title).FontSize(15).Weight(650).Color("$ink").Anchor(caution.A{Left: px(tourPad), Top: px(18)}),
	}
	y := 18.0 + 30
	for _, l := range lines {
		kids = append(kids, caution.Label(l).FontSize(tourBodyPx).Color("$inkDim").Anchor(caution.A{Left: px(tourPad), Top: px(y)}))
		y += tourLineH
	}
	y += 14
	first, last := t.step == 0, t.step == len(t.steps)-1
	var buttons []*caution.Node
	switch {
	case first:
		buttons = append(buttons, caution.Button("Not now").OnClick(t.end))
		t.next = caution.Button("Show me around").Primary().OnClick(func() { t.goTo(1) })
	case last:
		buttons = append(buttons, caution.Button("Back").OnClick(func() { t.goTo(t.step - 1) }))
		t.next = caution.Button("Done").Primary().OnClick(t.end)
	default:
		buttons = append(buttons, tourLink("Skip tour", t.end), caution.Button("Back").OnClick(func() { t.goTo(t.step - 1) }))
		t.next = caution.Button("Next").Primary().OnClick(func() { t.goTo(t.step + 1) })
	}
	buttons = append(buttons, t.next)
	if !first {
		kids = append(kids, caution.Label(fmt.Sprintf("%d of %d", t.step+1, len(t.steps))).FontSize(12).Color("$inkFaint").
			Anchor(caution.A{Left: px(tourPad), Top: px(y + 8)}))
	}
	kids = append(kids, caution.HStack().Gap(8).Align("center").Anchor(caution.A{Right: px(tourPad), Top: px(y)}).Kids(buttons...))
	h := y + 30 + 18
	t.bubbleW, t.bubbleH = w, h
	t.pose = st.pose
	t.bubble = caution.Panel().W(w).H(h).Radius(14).Bg("$panel").Border("$edge", 1).Shadow(24, 0, 8, "#00000066").Kids(kids...)
}

func tourLink(label string, fn func()) *caution.Node {
	return caution.Panel().W(textW(label, 12, false)*1.05+12).H(30).Kids(
		caution.Label(label).FontSize(12).Color("$inkFaint").Anchor(caution.A{CenterX: px(0), CenterY: px(0)}),
		caution.Glass().Anchor(fill()).OnPick(func(_, _ float64, _ *caution.Node) { fn() }),
	)
}

var tourSit = []walkPose{{"sit", 30}, {"sitFlick", 4}, {"sit", 22}, {"sitBlink", 2}, {"sit", 26}, {"sitFlick", 4}, {"sit", 12}, {"sitBlink", 2}}

func (t *tour) frame(tick int) string {
	switch t.pose {
	case "curl":
		return []string{"nap0", "nap1"}[tick/14%2] + t.face
	case "sit":
	default:
		return t.pose + t.face
	}
	total := 0
	for _, p := range tourSit {
		total += p.ticks
	}
	tick %= total
	for _, p := range tourSit {
		if tick < p.ticks {
			return p.frame + t.face
		}
		tick -= p.ticks
	}
	return "sit" + t.face
}

func (t *tour) animate() {
	tk := time.NewTicker(bean.tick)
	defer tk.Stop()
	tick := 0
	for {
		select {
		case <-t.stop:
			return
		case <-t.v.s.Done():
			return
		case <-tk.C:
			tick++
			t.v.s.Update(func() {
				if t.v.tour != t || t.hopping {
					t.clearZs()
					return
				}
				t.setFrame(t.frame(tick))
				t.driftZs(tick)
			})
		}
	}
}

func (t *tour) driftZs(tick int) {
	if t.pose != "curl" {
		t.clearZs()
		return
	}
	if tick >= t.zNext {
		size := []float64{11, 14, 18}[t.zCount%3]
		label := map[bool]string{true: "z", false: "Z"}[size < 12]
		dir := 1.0
		x := t.bx + 15*tourCell - 18
		if t.face == "L" {
			dir, x = -1, t.bx+6
		}
		z := &tourZ{size: size, sx: x, sy: t.by + 4*tourCell}
		z.node = caution.Label(label).FontSize(size).Weight(700).Color("$inkDim").FadeIn(300 * time.Millisecond)
		z.sx += dir * float64(t.zCount%3) * 9
		t.zCount++
		t.zs = append(t.zs, z)
		t.layer.Add(z.node)
		t.zNext = tick + 8
		if t.zCount%3 == 0 {
			t.zNext = tick + 22
		}
	}
	keep := t.zs[:0]
	for _, z := range t.zs {
		z.age++
		rise := float64(z.age) * 2.4
		dir := 1.0
		if t.face == "L" {
			dir = -1
		}
		z.node.Anchor(caution.A{Left: px(z.sx + dir*float64(z.age)*0.5), Top: px(z.sy - rise - z.size)})
		switch {
		case z.age == 20:
			z.node.FadeOut(400 * time.Millisecond)
			keep = append(keep, z)
		case z.age > 26:
			z.node.Remove()
		default:
			keep = append(keep, z)
		}
	}
	t.zs = keep
}

func (t *tour) clearZs() {
	for _, z := range t.zs {
		z.node.Remove()
	}
	t.zs = nil
}

func (t *tour) placeBubble(st tourStep, rects []tourRect) (float64, float64) {
	vw, vh := t.v.s.Viewport()
	bw, bh := t.bubbleW, t.bubbleH
	beanH := 10 * tourCell
	x, y := (vw-bw)/2, (vh-bh)/2
	if len(rects) > 0 {
		r := tourUnion(rects)
		if st.anchor >= 0 && st.anchor < len(rects) {
			r = rects[st.anchor]
		}
		avoid := rects
		if t.badge != nil {
			bw := textW(tourBadge, 12, false)*1.05 + 28
			avoid = append(append([]tourRect(nil), rects...), tourRect{(vw - bw) / 2, t.v.headerH(false) + 8, bw, 26})
		}
		x, y = tourPlace(st, r, avoid, vw, vh, bw, bh, beanH)
	}
	return x, y
}

func tourPlace(st tourStep, r tourRect, all []tourRect, vw, vh, bw, bh, beanH float64) (float64, float64) {
	along := func(lo, size, span float64) float64 {
		switch st.align {
		case "end":
			return lo + size - span
		case "center":
			return lo + (size-span)/2
		}
		return lo
	}
	clamp := func(v, lo, hi float64) float64 { return max(lo, min(v, max(lo, hi))) }
	try := func(place string) (float64, float64, bool) {
		var x, y float64
		switch place {
		case "below":
			x, y = clamp(along(r.x, r.w, bw), tourEdge, vw-bw-tourEdge), r.y+r.h+tourGap+beanH
		case "above":
			x, y = clamp(along(r.x, r.w, bw), tourEdge, vw-bw-tourEdge), r.y-tourGap-bh
		case "right":
			x, y = r.x+r.w+tourGap, clamp(along(r.y, r.h, bh), tourEdge+beanH, vh-bh-tourEdge)
		case "left":
			x, y = r.x-tourGap-bw, clamp(along(r.y, r.h, bh), tourEdge+beanH, vh-bh-tourEdge)
		case "inside":
			x = clamp(along(r.x+24, r.w-48, bw), tourEdge, vw-bw-tourEdge)
			y = clamp(r.y+r.h-bh-24, tourEdge+beanH, vh-bh-tourEdge)
			return x, y, true
		default:
			return 0, 0, false
		}
		if x < tourEdge || x+bw > vw-tourEdge || y-beanH < tourEdge || y+bh > vh-tourEdge {
			return 0, 0, false
		}
		box := tourRect{x, y - beanH, bw, bh + beanH}
		for _, o := range all {
			if tourOverlap(box, o) {
				return 0, 0, false
			}
		}
		return x, y, true
	}
	for _, p := range []string{st.place, "below", "above", "right", "left", "inside"} {
		if x, y, ok := try(p); ok {
			return x, y
		}
	}
	return (vw - bw) / 2, (vh - bh) / 2
}

func tourUnion(rs []tourRect) tourRect {
	u := rs[0]
	for _, r := range rs[1:] {
		x0, y0 := min(u.x, r.x), min(u.y, r.y)
		x1, y1 := max(u.x+u.w, r.x+r.w), max(u.y+u.h, r.y+r.h)
		u = tourRect{x0, y0, x1 - x0, y1 - y0}
	}
	return u
}

func tourOverlap(a, b tourRect) bool {
	return a.x < b.x+b.w && b.x < a.x+a.w && a.y < b.y+b.h && b.y < a.y+a.h
}

func (t *tour) uniforms(rects []tourRect) map[string]float64 {
	cr, cg, cb := tokenRGB(t.v.set, "stNeed")
	u := map[string]float64{"n": float64(min(len(rects), 2)), "cr": cr, "cg": cg, "cb": cb, "deep": t.deep}
	vw, vh := t.v.s.Viewport()
	for k, name := range []string{"a", "b"} {
		r := tourRect{-100, -100, 0, 0}
		if k < len(rects) {
			r = rects[k]
		}
		x0, y0 := max(r.x-tourRing, 2), max(r.y-tourRing, 2)
		x1, y1 := min(r.x+r.w+tourRing, vw-2), min(r.y+r.h+tourRing, vh-2)
		u[name+"x"], u[name+"y"] = x0, y0
		u[name+"w"], u[name+"h"] = max(x1-x0, 0), max(y1-y0, 0)
	}
	return u
}

const tourFrag = `
float box(vec2 p, vec4 r) {
  vec2 c = r.xy + r.zw * 0.5;
  vec2 q = abs(p - c) - r.zw * 0.5 + vec2(10.0);
  return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - 10.0;
}
vec4 effect(vec2 uv) {
  vec2 p = uv * u_res;
  float d = 100000.0;
  if (n > 0.5) { d = min(d, box(p, vec4(ax, ay, aw, ah))); }
  if (n > 1.5) { d = min(d, box(p, vec4(bx, by, bw, bh))); }
  float dim = deep * smoothstep(-0.5, 0.5, d);
  float ring = n > 0.5 ? 1.0 - smoothstep(0.75, 1.75, abs(d)) : 0.0;
  vec3 col = mix(vec3(0.02, 0.03, 0.04), vec3(cr, cg, cb), ring);
  return vec4(col, max(dim, ring));
}`

func sampleHub(set Settings) *Hub {
	h := newHub(map[string]string{"claude": "true", "codex": "true", "gemini": "true"}, "")
	h.sample = true
	h.runDemo(len(demoPlans))
	h.settings = Settings{Theme: set.Theme, Themes: set.Themes, ThemeLooks: set.ThemeLooks, Mode: "default", IdleOff: true, SidebarW: set.SidebarW}
	now := time.Now()
	working := map[string]int{"fix-login-redirect": 16, "billing-api": 14, "invoice-pdf": 9, "sso-docs": 12}
	for _, a := range h.Agents() {
		a.mu.Lock()
		title := a.Meta.Title
		if secs, ok := working[title]; ok {
			lines := demoJobs[title].lines("Read")
			a.State = Working
			a.station = "Read"
			a.Activity = lines[min(1, len(lines)-1)]
			a.TurnFrom = now.Add(-time.Duration(secs) * time.Second)
		}
		a.mu.Unlock()
	}
	return h
}
