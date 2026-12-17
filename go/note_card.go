package main

import (
	"fmt"
	"math"
	"strings"

	caution "github.com/nullentropy/caution"
)

const (
	noteCardW    = 620.0
	noteCardMinW = 180.0
	noteCardPad  = 12.0
	noteCardGap  = 5.0
	noteHeadH    = 18.0
	noteLineH    = 18.0
	noteGutterW  = 22.0
	noteTickH    = 12.0
)

const noteSource = "Agent's reasoning"

type noteLine struct {
	spans  []caution.Span
	indent float64
}

type noteHit struct {
	x0, x1, y0, y1 float64
	run            func()
}

type noteCard struct {
	id          string
	from, first int
	rows        int
	node        *caution.Node
	hits        []noteHit
}

func spanW(s caution.Span, size float64) float64 {
	w := 0
	if s.Bold {
		w = 700
	}
	n, _ := caution.MeasureText(s.Text, size, caution.TextOpts{Mono: s.Mono, Italic: s.Italic, Weight: w, Family: s.Font})
	return n
}

func spansW(spans []caution.Span, size float64) float64 {
	n := 0.0
	for _, s := range spans {
		n += spanW(s, size)
	}
	return n
}

func splitWords(spans []caution.Span) []caution.Span {
	var out []caution.Span
	for _, s := range spans {
		for i, para := range strings.Split(s.Text, "\n") {
			if i > 0 {
				out = append(out, caution.Span{Text: "\n"})
			}
			for para != "" {
				end := len(para) - len(strings.TrimLeft(para, " \t"))
				if end == 0 {
					if end = strings.IndexAny(para, " \t"); end < 0 {
						end = len(para)
					}
				}
				out = append(out, withText(s, para[:end]))
				para = para[end:]
			}
		}
	}
	return out
}

func joinSpans(words []caution.Span) []caution.Span {
	var out []caution.Span
	for _, w := range words {
		if n := len(out); n > 0 && withText(out[n-1], "") == withText(w, "") {
			out[n-1].Text += w.Text
			continue
		}
		out = append(out, w)
	}
	return out
}

func wrapSpans(spans []caution.Span, size, width float64) []noteLine {
	var lines []noteLine
	var line []caution.Span
	used, indent, hang := 0.0, 0.0, 0.0
	flush := func() {
		lines = append(lines, noteLine{joinSpans(line), indent})
		line, used = nil, 0
	}
	for _, w := range splitWords(spans) {
		if w.Text == "\n" {
			flush()
			indent, hang = 0, 0
			continue
		}
		if len(line) == 0 && strings.TrimSpace(w.Text) == "•" {
			hang = spanW(withText(w, "• "), size)
		}
		need := spanW(w, size)
		if len(line) > 0 && indent+used+need > width {
			flush()
			indent = hang
			if strings.TrimSpace(w.Text) == "" {
				continue
			}
		}
		for indent+need > width {
			rs := []rune(w.Text)
			cut := max(1, int(float64(len(rs))*(width-indent)/need)-1)
			if cut >= len(rs) {
				break
			}
			line = append(line, withText(w, string(rs[:cut])))
			flush()
			indent = hang
			w = withText(w, string(rs[cut:]))
			need = spanW(w, size)
		}
		line = append(line, w)
		used += need
	}
	flush()
	return lines
}

func (sp noteSpot) label(src []diffLine) string {
	if sp.from < 0 || sp.after >= len(src) {
		return ""
	}
	word, a, b := "Line", src[sp.from].new, src[sp.after].new
	if sp.side == "old" {
		word, a, b = "Removed line", src[sp.from].old, src[sp.after].old
	}
	switch {
	case a <= 0 || b <= 0:
		return ""
	case a == b:
		return fmt.Sprintf("%s %d", word, a)
	}
	return fmt.Sprintf("%ss %d-%d", word, a, b)
}

func (d *diffView) cardLeft() float64 {
	return d.gutterW() + 2*d.numW + diffPadL + 2*diffCharW
}

func (d *diffView) cardW() float64 {
	w := d.w
	if w <= 0 && d.measure != nil {
		w, _ = d.measure()
	}
	return min(noteCardW, max(noteCardMinW, w-d.cardLeft()-diffBarW-noteCardPad))
}

func (d *diffView) gutterW() float64 {
	if len(d.spots) == 0 {
		return 0
	}
	return noteGutterW
}

func (d *diffView) newCard(sp noteSpot, width float64) *noteCard {
	c := &noteCard{id: sp.id}
	lines := wrapSpans(markdownSpans(strings.TrimSpace(sp.text)), diffFont, width-2*noteCardPad-4)
	head := []caution.Span{
		{Text: icNote, Font: "Lucide", Color: "$accent"},
		{Text: "  " + noteSource, Bold: true, Color: "$inkDim"},
	}
	if at := sp.label(d.src); at != "" {
		head = append(head, caution.Span{Text: "   " + at, Color: "$inkFaint"})
	}
	textTop := noteCardPad/2 + noteHeadH + 2
	tall := textTop + float64(len(lines))*noteLineH + noteCardPad/2 + 2
	c.rows = int(math.Ceil((tall + 2*noteCardGap) / diffRowH))
	h := float64(c.rows)*diffRowH - 2*noteCardGap
	headTop := noteCardPad/2 + (h-tall)/4 + 1
	textTop += (h-tall)/2 + 2
	c.node = caution.Panel().W(width).H(h).Radius(6).Bg("$panel").Border("$controlEdge", 1).Clips().Kids(
		caution.RichText(head...).FontSize(diffFont).Anchor(caution.A{Left: px(noteCardPad), Top: px(headTop)}))
	if d.onDismiss != nil {
		x := noteCardPad + spansW(head, diffFont) + 18
		c.node.Add(caution.Label("Dismiss").FontSize(diffFont).Color("$accent").Anchor(caution.A{Left: px(x), Top: px(headTop)}))
		c.hits = append(c.hits, noteHit{x - 6, x + spanW(caution.Span{Text: "Dismiss"}, diffFont) + 6, 0, textTop, func() { d.onDismiss(sp.id) }})
	}
	for i, l := range lines {
		y := textTop + float64(i)*noteLineH
		c.node.Add(caution.RichText(l.spans...).FontSize(diffFont).Color("$ink").Anchor(caution.A{Left: px(noteCardPad + l.indent), Top: px(y)}))
		x := noteCardPad + l.indent
		for _, s := range l.spans {
			w := spanW(s, diffFont)
			if s.Action != "" && d.onLink != nil {
				c.hits = append(c.hits, noteHit{x, x + w, y, y + noteLineH, func() { d.onLink(s.Action) }})
			}
			x += w
		}
	}
	return c
}

func (d *diffView) placeCards() {
	if d.cardBox == nil {
		return
	}
	var show []*caution.Node
	for _, c := range d.cards {
		y := float64(c.first)*diffRowH - d.top
		if y > d.h || y+float64(c.rows)*diffRowH < 0 {
			continue
		}
		edge := "$controlEdge"
		if c.id == d.focus {
			edge = "$accent"
		}
		show = append(show, c.node.Border(edge, 1).Anchor(caution.A{Left: px(d.cardLeft()), Top: px(y + noteCardGap)}))
	}
	d.cardBox.SetKids(show...)
}

func (d *diffView) placeTicks() {
	if d.rail == nil {
		return
	}
	if len(d.cards) == 0 || d.onTick == nil || d.h <= 0 || d.contentH() <= d.h {
		d.rail.Clear()
		d.railAt = [3]float64{}
		return
	}
	at := [3]float64{d.h, d.contentH(), float64(len(d.cards))}
	if d.railAt == at {
		return
	}
	d.railAt = at
	d.rail.Clear()
	for _, c := range d.cards {
		y := (d.h - noteTickH) * float64(c.from) / float64(max(d.total()-1, 1))
		d.rail.Add(caution.Panel().H(noteTickH).Anchor(caution.A{Left: px(0), Right: px(0), Top: px(y)}).Kids(
			caution.Panel().H(4).Radius(1).Bg("$accent").Anchor(caution.A{Left: px(2), Right: px(1), CenterY: px(0)}),
			caution.Glass().Anchor(fill()).Tip("Go to this note").OnPick(func(_, _ float64, _ *caution.Node) { d.onTick(c.id) })))
	}
}

func (d *diffView) hitCard(x, y float64) func() {
	x -= d.cardLeft()
	y += d.top
	for _, c := range d.cards {
		cy := y - float64(c.first)*diffRowH - noteCardGap
		for _, h := range c.hits {
			if x >= h.x0 && x <= h.x1 && cy >= h.y0 && cy < h.y1 {
				return h.run
			}
		}
	}
	return nil
}

func (d *diffView) reveal(id string) {
	d.focus = id
	d.fit()
	for _, c := range d.cards {
		if c.id != id {
			continue
		}
		top, bottom := float64(c.from)*diffRowH, float64(c.first+c.rows)*diffRowH
		if top < d.top || bottom > d.top+d.h {
			d.top = max(top-d.h/3, bottom+diffRowH-d.h)
		}
	}
	d.bind()
}
