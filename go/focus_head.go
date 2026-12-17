package main

import (
	"math"
	"time"

	caution "github.com/nullentropy/caution"
	"github.com/nullentropy/caution/terminal/gfx"
)

const (
	headLeft   = 58.0
	headEdge   = 14.0
	headClear  = 16.0
	headRowGap = 9.0
	headEndGap = 8.0
)

func propW(n *caution.Node) float64 {
	w, _ := n.Prop("width").(float64)
	return w
}

func stackGap(n *caution.Node) float64 {
	if g, ok := n.Prop("spacing").(float64); ok {
		return g
	}
	return 8
}

func stackW(n *caution.Node) float64 {
	kids := n.Children()
	w := stackGap(n) * float64(max(0, len(kids)-1))
	for _, k := range kids {
		w += propW(k)
	}
	return w
}

func labelW(s string, size float64, weight int) float64 {
	if s == "" {
		return 0
	}
	return math.Ceil(drawnW(s, size, gfx.FontOpts{Weight: weight})) + 1
}

func fitHeadRow(avail, lead, title, op, chip, status, trail float64) (showChip, showStatus bool, titleW float64) {
	need := func(c, s bool) float64 {
		w := lead + headRowGap + title + op
		if c && chip > 0 {
			w += headRowGap + chip
		}
		if s && status > 0 {
			w += headRowGap + status
		}
		if trail > 0 {
			w += headRowGap + trail
		}
		return w
	}
	switch {
	case need(true, true) <= avail:
		return true, true, title
	case need(true, false) <= avail:
		return true, false, title
	}
	return false, false, min(title, max(0, title-(need(false, false)-avail)))
}

func (f *focusView) fitHead() {
	if f == nil || f.row == nil || f.ends == nil {
		return
	}
	clear := headEdge + stackW(f.ends) + headClear
	f.head.Anchor(caution.A{Left: px(headLeft), Right: px(clear), CenterY: px(0)})
	avail := math.Inf(1)
	if f.topW > 0 {
		avail = f.topW - headLeft - clear
	}
	setKid(f.top, f.back, f.topW <= 0 || f.topW-clear >= headEdge+propW(f.back.Children()[0])+headEndGap)
	title := labelW(f.titleText, 15, 650)
	status := 0.0
	if f.stateText != "" {
		status = labelW(f.stateText, 12, 550) + 4
	}
	chip, stat, tw := fitHeadRow(avail, propW(f.icon.box), title, stackGap(f.titleRow)+stackW(f.op.box), propW(f.agentChip), status, f.flags.w)
	f.title.W(tw)
	f.stateBox.W(status)
	kids := []*caution.Node{f.icon.box, f.titleRow}
	if chip {
		kids = append(kids, f.agentChip)
	}
	if stat && status > 0 {
		kids = append(kids, f.stateBox)
	}
	if f.flags.w > 0 {
		kids = append(kids, f.flags.box)
	}
	setKids(f.row, kids)
}

func (f *focusView) measureHead() {
	if f.top == nil {
		return
	}
	f.top.Bounds(func(_, _, w, _ float64) {
		if f.v.focus != f || w == f.topW && w > 0 {
			return
		}
		f.topW = w
		f.fitHead()
		if later := f.v.later(); later != nil {
			later(100*time.Millisecond, f.measureHead)
		}
	})
}
