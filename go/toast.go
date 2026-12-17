package main

import (
	"strings"
	"time"

	caution "github.com/nullentropy/caution"
)

const (
	toastFor   = 4 * time.Second
	toastMaxW  = 420.0
	toastPadX  = 14.0
	toastLineH = 18.0
	toastGap   = 8.0
	toastHang  = 12.0
)

type toastLine struct {
	text string
	hang bool
}

func (v *View) toast(text string) {
	var lines []toastLine
	for _, para := range strings.Split(text, "\n") {
		for i, l := range wrapLines(para, 13, toastMaxW-2*toastPadX-toastHang) {
			lines = append(lines, toastLine{l, i > 0})
		}
	}
	w := 0.0
	for _, l := range lines {
		w = max(w, min(toastMaxW, textW(l.text, 13, false)*1.05+2*toastPadX+toastHang))
	}
	var n *caution.Node
	gone := func() {
		if n.Parent() == v.toastBox {
			n.Remove()
		}
	}
	// one label per measured line so the box height matches what is drawn
	var kids []*caution.Node
	for i, l := range lines {
		x := toastPadX
		if l.hang {
			x += toastHang
		}
		kids = append(kids, caution.Label(l.text).FontSize(13).Color("$ink").Anchor(caution.A{Left: px(x), Top: px(10 + float64(i)*toastLineH)}))
	}
	kids = append(kids, caution.Glass().Anchor(fill()).OnPick(func(_, _ float64, _ *caution.Node) { gone() }))
	n = caution.Panel().W(w).H(float64(len(lines))*toastLineH+20).Bg("$panel").Radius(8).Border("$edge", 1).
		Shadow(18, 0, 6, "#00000040").FadeIn(150 * time.Millisecond).Kids(kids...)
	head, _ := v.header.Prop("height").(float64)
	bar, _ := v.uiBar.Prop("height").(float64)
	v.toastBox.Anchor(caution.A{Right: px(headerPadR), Top: px(head + bar + 1 + toastGap)})
	v.toastBox.Add(n)
	if later := v.later(); later != nil {
		later(toastFor+time.Duration(min(len(lines)-1, 6))*time.Second, gone)
	}
}
