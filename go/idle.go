package main

import (
	"math/rand/v2"
	"os"
	"time"

	"github.com/nullentropy/caution"
)

const (
	idleFadeIn  = 1500 * time.Millisecond
	idleFadeOut = 150 * time.Millisecond
)

var idleTest, _ = time.ParseDuration(os.Getenv("SWITCHBOARD_IDLE"))

func idleAfter() time.Duration {
	if idleTest > 0 {
		return idleTest
	}
	return 5 * time.Minute
}

type idleGate struct {
	after   time.Duration
	idle    bool
	blocked bool
	since   time.Time
}

func (g *idleGate) update(idle, blocked bool, now time.Time) {
	if g.blocked && !blocked {
		g.since = now
	}
	g.idle, g.blocked = idle, blocked
}

func (g *idleGate) wait(now time.Time) (time.Duration, bool) {
	if !g.idle || g.blocked {
		return 0, false
	}
	return max(0, g.after-now.Sub(g.since)), true
}

type idleFX struct {
	gate   idleGate
	veil   *caution.Node
	scene  idleScene
	timer  *time.Timer
	gen    int
	asking bool
}

type idleRect struct{ x, y, w, h float64 }

type idleStage struct {
	w, h, floor float64
	spots       []idleRect
}

type idleScene interface {
	node() *caution.Node
	retint(set Settings)
	stop()
}

type idleEffect struct {
	name  string
	start func(v *View, st idleStage) idleScene
}

var idleEffects = []idleEffect{
	{"bean", startCreature(bean)},
}

func pickIdleEffect() idleEffect {
	for _, e := range idleEffects {
		if e.name == os.Getenv("SWITCHBOARD_IDLE_EFFECT") {
			return e
		}
	}
	return idleEffects[rand.IntN(len(idleEffects))]
}

func (v *View) watchIdle() {
	v.idle.gate = idleGate{after: idleAfter(), blocked: true}
	v.s.OnIdle(idleAfter(), func(idle bool) {
		v.idle.gate.idle = idle
		v.syncIdle()
	})
	v.s.OnVisible(func(bool) { v.syncIdle() })
	preloadWalker(v)
	v.syncIdle()
}

func (v *View) idleBlocked() bool {
	return v.tour != nil || v.set.IdleOff || v.focus != nil || v.dialog != nil || v.settings != nil || !v.s.Visible() || v.hub.anyBusy()
}

func (v *View) syncIdle() {
	if v.s == nil {
		return
	}
	now := time.Now()
	g := &v.idle.gate
	g.update(g.idle, v.idleBlocked(), now)
	if g.blocked || !g.idle {
		v.hideIdle()
	}
	v.idle.gen++
	if v.idle.timer != nil {
		v.idle.timer.Stop()
		v.idle.timer = nil
	}
	d, ok := g.wait(now)
	switch {
	case !ok || v.idle.veil != nil:
	case d == 0:
		v.showIdle()
	default:
		gen := v.idle.gen
		v.idle.timer = time.AfterFunc(d, func() {
			v.s.Update(func() {
				if gen == v.idle.gen {
					v.syncIdle()
				}
			})
		})
	}
}

func (v *View) showIdle() {
	if v.idle.asking || reduceMotion() {
		return
	}
	nodes := v.idleTargets()
	var body, field idleRect
	rects := make([]idleRect, len(nodes))
	left := len(nodes) + 2
	got := func() {
		if left--; left > 0 {
			return
		}
		v.idle.asking = false
		if d, ok := v.idle.gate.wait(time.Now()); !ok || d > 0 || v.idle.veil != nil {
			return
		}
		st := idleStage{w: body.w, h: body.h, floor: field.y + field.h - body.y}
		for _, r := range rects {
			r.x, r.y = r.x-body.x, r.y-body.y
			if len(st.spots) == idleSpots || r.w <= 0 || r.x+r.w < 0 || r.y+r.h < 0 || r.x > body.w || r.y > body.h {
				continue
			}
			st.spots = append(st.spots, r)
		}
		v.idle.scene = pickIdleEffect().start(v, st)
		v.idle.veil = caution.Veil().FadeIn(idleFadeIn).Clips().OnDismiss(v.hideIdle).Kids(v.idle.scene.node())
		v.body.Add(v.idle.veil)
	}
	v.idle.asking = true
	ask := func(n *caution.Node, dst *idleRect) {
		n.Bounds(func(x, y, w, h float64) { *dst = idleRect{x, y, w, h}; got() })
	}
	ask(v.body, &body)
	ask(v.field, &field)
	for i, n := range nodes {
		ask(n, &rects[i])
	}
}

const idleSpots = 6

func (v *View) idleTargets() []*caution.Node {
	var lists [][]*caution.Node
	for _, s := range v.sections {
		if s.shown {
			lists = append(lists, s.body.Children())
		}
	}
	var out []*caution.Node
	for i := 0; len(out) < 2*idleSpots; i++ {
		added := false
		for _, l := range lists {
			if i < len(l) {
				out = append(out, l[i])
				added = true
			}
		}
		if !added {
			break
		}
	}
	return out
}

func (v *View) hideIdle() {
	veil := v.idle.veil
	if veil == nil {
		return
	}
	v.idle.scene.stop()
	v.idle.veil, v.idle.scene = nil, nil
	veil.FadeOut(idleFadeOut)
	v.later()(2*idleFadeOut, veil.Remove)
}

func (v *View) retintIdle() {
	preloadWalker(v)
	if v.idle.scene != nil {
		v.idle.scene.retint(v.set)
	}
}

func (h *Hub) anyBusy() bool {
	for _, a := range append(h.Agents(), h.Dispatcher) {
		if a == nil {
			continue
		}
		a.mu.Lock()
		st := a.State
		a.mu.Unlock()
		if st == Working || st == Starting || st == Background {
			return true
		}
	}
	return false
}
