package main

import (
	"bytes"
	"cmp"
	"encoding/base64"
	"image"
	"image/color"
	"image/png"
	"math"
	"math/rand/v2"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/nullentropy/caution"
)

const (
	walkPx    = 3.0
	walkPNG   = 6
	walkInset = 14.0
	walkMoves = 8
)

const (
	walkAway  = -3
	walkFloor = -1
)

var walkArtCache = struct {
	sync.Mutex
	m map[string]string
}{m: map[string]string{}}

type creature struct {
	name       string
	cols, rows int
	pace       float64
	tick       time.Duration
	walk       []string
	air        []string
	hopUp      []walkPose
	hopDown    []walkPose
	land       []walkPose
	side       map[string][]string
	front      map[string][]string
	acts       func(face, back string) [][]walkPose
}

var creatures = []*creature{bean}

func (c *creature) w() float64 { return float64(c.cols) * walkPx }

func (c *creature) h() float64 { return float64(c.rows) * walkPx }

func (c *creature) art(set Settings) map[string]string {
	out := map[string]string{}
	for name, rows := range c.side {
		out[name+"R"] = pixelArt(set, c, rows)
		out[name+"L"] = pixelArt(set, c, mirror(rows))
	}
	for name, rows := range c.front {
		out[name] = pixelArt(set, c, rows)
	}
	return out
}

func shade(c color.NRGBA, k float64) color.NRGBA {
	return color.NRGBA{uint8(float64(c.R) * k), uint8(float64(c.G) * k), uint8(float64(c.B) * k), 255}
}

func pixelArt(set Settings, c *creature, rows []string) string {
	sig, cols := spritePalette(set)
	cols['N'], cols['k'] = shade(cols['n'], 0.72), shade(cols['n'], 0.32)
	cols['W'] = color.NRGBA{0xf6, 0xf3, 0xec, 0xff}
	key := sig + c.name + strings.Join(rows, "\n")
	walkArtCache.Lock()
	defer walkArtCache.Unlock()
	if u, ok := walkArtCache.m[key]; ok {
		return u
	}
	img := image.NewNRGBA(image.Rect(0, 0, c.cols*walkPNG, c.rows*walkPNG))
	for y, row := range rows {
		for x := 0; x < len(row); x++ {
			col, ok := cols[row[x]]
			if !ok {
				continue
			}
			for dy := range walkPNG {
				for dx := range walkPNG {
					img.SetNRGBA(x*walkPNG+dx, y*walkPNG+dy, col)
				}
			}
		}
	}
	var buf bytes.Buffer
	png.Encode(&buf, img)
	u := "data:image/png;base64," + base64.StdEncoding.EncodeToString(buf.Bytes())
	walkArtCache.m[key] = u
	return u
}

func preloadWalker(v *View) {
	if v.s == nil {
		return
	}
	var urls []string
	for _, c := range creatures {
		for _, u := range c.art(v.set) {
			urls = append(urls, u)
		}
	}
	v.s.Preload(urls...)
}

type walkPose struct {
	frame string
	ticks int
}

type walkStep struct {
	kind        string
	x, y        float64
	ax, ay, arc float64
	n, i, land  int
	fly         int
	pre, post   []walkPose
	poses       []walkPose
	wait        time.Duration
}

type walker struct {
	c     *creature
	v     *View
	st    idleStage
	img   *caution.Node
	art   map[string]string
	src   string
	x, y  float64
	face  string
	on    int
	plan  []walkStep
	moves int
	side  float64
	gen   int
	timer *time.Timer
}

func startCreature(c *creature) func(v *View, st idleStage) idleScene {
	return func(v *View, st idleStage) idleScene {
		st.spots = walkable(st.spots, c.h())
		w := &walker{c: c, v: v, st: st, art: c.art(v.set), face: "R", on: walkAway, x: -1000, side: 1}
		w.img = caution.Image(w.art["standR"]).W(c.w()).H(c.h())
		w.place()
		w.run(w.gen)
		return w
	}
}

func walkable(spots []idleRect, h float64) []idleRect {
	var out []idleRect
	for i, a := range spots {
		clear := true
		for j, b := range spots {
			if i != j && b.x < a.x+a.w && a.x < b.x+b.w && b.y < a.y && b.y+b.h > a.y-h-4 {
				clear = false
			}
		}
		if clear {
			out = append(out, a)
		}
	}
	return out
}

func (w *walker) node() *caution.Node { return w.img }

func (w *walker) retint(set Settings) {
	w.art = w.c.art(set)
	w.src = ""
}

func (w *walker) stop() {
	w.gen++
	if w.timer != nil {
		w.timer.Stop()
		w.timer = nil
	}
}

func (w *walker) place() {
	w.img.Anchor(caution.A{Left: px(math.Round(w.x - w.c.w()/2)), Top: px(math.Round(w.y - w.c.h()))})
}

func (w *walker) show(frame string) {
	if src := w.art[frame]; src != w.src {
		w.src = src
		w.img.SetSrc(src)
	}
	w.place()
}

func (w *walker) run(gen int) {
	if gen != w.gen {
		return
	}
	if len(w.plan) == 0 {
		w.plan = w.next()
	}
	s := &w.plan[0]
	s.i++
	delay := w.c.tick
	switch s.kind {
	case "walk":
		dx := s.x - w.x
		if dx != 0 {
			w.face = faceOf(dx)
		}
		w.x += math.Copysign(min(w.c.pace, math.Abs(dx)), dx)
		w.show(w.c.walk[(s.i/2)%len(w.c.walk)] + w.face)
		if w.x == s.x {
			w.show("stand" + w.face)
			s.i = s.n
		}
	case "hop":
		pre := poseTicks(s.pre)
		switch {
		case s.i <= pre:
			if s.i == 1 && s.x != w.x {
				w.face = faceOf(s.x - w.x)
			}
			s.ax, s.ay = w.x, w.y
			w.show(poseAt(s.pre, s.i) + w.face)
		case s.i <= pre+s.fly:
			t := float64(s.i-pre) / float64(s.fly)
			w.x = s.ax + (s.x-s.ax)*t
			w.y = s.ay + (s.y-s.ay)*t - s.arc*4*t*(1-t)
			slope := ((s.y - s.ay) - s.arc*4*(1-2*t)) / (math.Abs(s.y-s.ay) + 4*s.arc + 1)
			frame := w.c.air[1]
			switch {
			case slope < -0.2:
				frame = w.c.air[0]
			case slope > 0.2:
				frame = w.c.air[2]
			}
			w.show(frame + w.face)
		default:
			w.on, w.x, w.y = s.land, s.x, s.y
			w.show(poseAt(s.post, s.i-pre-s.fly) + w.face)
		}
	case "pose":
		at := s.i
		for _, p := range s.poses {
			if at <= p.ticks {
				w.show(p.frame)
				break
			}
			at -= p.ticks
		}
	case "away":
		w.on, w.x = walkAway, -1000
		w.place()
		delay = s.wait
	}
	if s.i >= s.n {
		w.plan = w.plan[1:]
	}
	w.timer = time.AfterFunc(delay, func() { w.v.s.Update(func() { w.run(gen) }) })
}

func faceOf(dx float64) string {
	if dx < 0 {
		return "L"
	}
	return "R"
}

func (w *walker) span(on int) (lo, hi, y float64) {
	if on >= 0 {
		t := w.st.spots[on]
		return t.x + walkInset, t.x + t.w - walkInset, t.y
	}
	return 20, w.st.w - 20, w.st.floor
}

func poses(ps ...walkPose) walkStep {
	n := 0
	for _, p := range ps {
		n += p.ticks
	}
	return walkStep{kind: "pose", n: n, poses: ps}
}

func (w *walker) next() []walkStep {
	if w.on == walkAway {
		return w.enter()
	}
	if w.moves >= walkMoves {
		return w.leave()
	}
	w.moves++
	back := "L"
	if w.face == "L" {
		back = "R"
	}
	r := rand.IntN(10)
	if w.on == walkFloor && len(w.st.spots) > 0 && r >= 4 {
		return w.hopTo(w.nearest())
	}
	lo, hi, _ := w.span(w.on)
	switch {
	case r < 4:
		return []walkStep{{kind: "walk", x: lo + rand.Float64()*(hi-lo), n: math.MaxInt}}
	case r < 7:
		acts := w.c.acts(w.face, back)
		return []walkStep{poses(acts[rand.IntN(len(acts))]...)}
	case len(w.st.spots) > 1:
		return w.hopTo(w.nearest())
	}
	return []walkStep{{kind: "walk", x: lo + rand.Float64()*(hi-lo), n: math.MaxInt}}
}

func (w *walker) nearest() int {
	type cand struct {
		i int
		d float64
	}
	var cs []cand
	for i, t := range w.st.spots {
		if i == w.on {
			continue
		}
		cx := math.Max(t.x, math.Min(t.x+t.w, w.x))
		cs = append(cs, cand{i, math.Hypot(cx-w.x, t.y-w.y)})
	}
	slices.SortFunc(cs, func(a, b cand) int { return cmp.Compare(a.d, b.d) })
	return cs[rand.IntN(min(2, len(cs)))].i
}

func (w *walker) hopTo(j int) []walkStep {
	t := w.st.spots[j]
	tlo, thi := t.x+walkInset, t.x+t.w-walkInset
	lo, hi, y := w.span(w.on)
	tx := math.Max(tlo, math.Min(thi, w.x))
	edge := math.Max(lo, math.Min(hi, tx))
	land := tx
	if tx != edge {
		land += math.Copysign(12+rand.Float64()*24, tx-edge)
	}
	land = math.Max(tlo, math.Min(thi, land))
	return []walkStep{{kind: "walk", x: edge, n: math.MaxInt}, w.hop(edge, y, land, t.y, j)}
}

func (w *walker) hop(x0, y0, x1, y1 float64, land int) walkStep {
	dist := math.Hypot(x1-x0, y1-y0)
	arc := 14 + 0.15*math.Abs(x1-x0)
	if y1 > y0 {
		arc = 10
	} else {
		arc += 0.5 * (y0 - y1)
	}
	fly := max(6, min(18, int(dist/14)))
	pre := w.c.hopDown
	if y1 < y0-4 {
		pre = w.c.hopUp
	}
	return walkStep{kind: "hop", x: x1, y: y1, arc: arc, fly: fly, pre: pre, post: w.c.land,
		n: poseTicks(pre) + fly + poseTicks(w.c.land), land: land}
}

func (w *walker) leave() []walkStep {
	side := 1.0
	if w.x < w.st.w/2 {
		side = -1
	}
	out := w.st.w + w.c.w()
	if side < 0 {
		out = -w.c.w()
	}
	var steps []walkStep
	if w.on >= 0 {
		lo, hi, y := w.span(w.on)
		edge := hi
		if side < 0 {
			edge = lo
		}
		steps = append(steps,
			walkStep{kind: "walk", x: edge, n: math.MaxInt},
			w.hop(edge, y, edge+side*30, w.st.floor, walkFloor))
	}
	w.side, w.moves = side, 0
	return append(steps,
		walkStep{kind: "walk", x: out, n: math.MaxInt},
		walkStep{kind: "away", n: 1, wait: time.Duration(2000+rand.IntN(2000)) * time.Millisecond})
}

func (w *walker) enter() []walkStep {
	side := -w.side
	w.y, w.on = w.st.floor, walkFloor
	w.x, w.face = w.st.w+w.c.w(), "L"
	x := w.st.w - 40 - rand.Float64()*100
	if side < 0 {
		w.x, w.face, x = -w.c.w(), "R", 40+rand.Float64()*100
	}
	return []walkStep{{kind: "walk", x: x, n: math.MaxInt}}
}

func stack(top []string, rest ...string) []string {
	return append(append([]string(nil), top...), rest...)
}

func poseTicks(ps []walkPose) int {
	n := 0
	for _, p := range ps {
		n += p.ticks
	}
	return n
}

func poseAt(ps []walkPose, i int) string {
	for _, p := range ps {
		if i <= p.ticks {
			return p.frame
		}
		i -= p.ticks
	}
	return ps[len(ps)-1].frame
}
