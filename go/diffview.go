package main

import (
	"fmt"
	"math"
	"strconv"

	caution "github.com/nullentropy/caution"
)

const (
	diffRowH  = 18.0
	diffFont  = 12.0
	diffCharW = diffFont * 0.6
	diffPadL  = 8.0
	diffBarW  = 6.0
	diffSeam  = 1.0
)

type diffRow struct {
	box, oldCell, newCell, old, new, sign, text *caution.Node
	mark, flag, act                             *caution.Node
}

type noteSpot struct {
	id, text    string
	side        string
	from, after int
}

type rowAction struct {
	label string
	run   func()
}

type rowRef struct {
	src, spot int
}

type diffView struct {
	node, rowsBox, thumb *caution.Node
	glass                *caution.Node
	rows                 []diffRow
	src                  []diffLine
	lines                []diffLine
	refs                 []rowRef
	spots                []noteSpot
	marked               []bool
	starts               []bool
	cards                []*noteCard
	cardBox, rail        *caution.Node
	railAt               [3]float64
	wrapW                float64
	sel                  [2]int
	dragging, grow       bool
	focus                string
	hunkNotes            map[int]int
	foot                 string
	numW, w, h, top      float64
	col, widest          int
	measure              func() (float64, float64)
	actions              func(src int) []rowAction
	onDismiss            func(id string)
	onTick               func(id string)
	onLink               func(target string)
	onSelect             func(lines []diffLine)
	laid                 [3]float64
}

func newDiffView() *diffView {
	d := &diffView{}
	d.rowsBox = caution.Panel().Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)})
	d.thumb = caution.Panel().W(diffBarW).Radius(3).Bg("$edge")
	d.glass = d.pointer(caution.Glass().Anchor(fill()).OnWheel(func(_, _, dx, dy float64) { d.scrollBy(dx, dy) }))
	d.node = caution.Panel().Bg("$codeBg").Clips().Kids(d.rowsBox, d.glass, d.thumb)
	d.sel = [2]int{-1, -1}
	return d
}

func (d *diffView) pointer(g *caution.Node) *caution.Node {
	return g.OnPick(func(x, y float64, _ *caution.Node) { d.press(x, y) }).
		OnDragTo(func(_, y float64) { d.drag(y) }).
		OnDrop(func(_, y float64) { d.drop(y) })
}

func (d *diffView) still() {
	d.glass.Remove()
	d.glass = d.pointer(caution.Glass().Anchor(fill()))
	d.node.Add(d.glass)
}

func (d *diffView) setLines(lines []diffLine, foot string) {
	d.src, d.foot, d.spots, d.focus = lines, foot, nil, ""
	d.top, d.col = 0, 0
	d.sel, d.dragging = [2]int{-1, -1}, false
	most := 0
	d.widest = 0
	for _, l := range lines {
		most = max(most, l.old, l.new)
		d.widest = max(d.widest, len([]rune(expandTabs(l.text))))
	}
	d.numW = float64(len(strconv.Itoa(max(most, 99))))*diffCharW + 12
	if most == 0 {
		d.numW = 0
	}
	d.expand()
	d.bind()
}

func (d *diffView) setNotes(spots []noteSpot) {
	d.spots = spots
	d.sel, d.dragging = [2]int{-1, -1}, false
	if len(spots) > 0 && d.cardBox == nil {
		d.cardBox = caution.Panel().Anchor(fill())
		d.rail = caution.Panel().W(noteTickH).Anchor(caution.A{Right: px(0), Top: px(0), Bottom: px(0)})
		d.node.Insert(1, d.cardBox)
		d.node.Add(d.rail)
	}
	d.expand()
	d.bind()
}

func (d *diffView) expand() {
	d.wrapW = d.cardW()
	d.cards, d.railAt = nil, [3]float64{}
	d.marked = make([]bool, len(d.src))
	d.starts = make([]bool, len(d.src))
	after := map[int][]int{}
	for k, sp := range d.spots {
		for i := max(sp.from, 0); i <= sp.after && i < len(d.src); i++ {
			d.marked[i] = true
		}
		if sp.from >= 0 && sp.from < len(d.src) {
			d.starts[sp.from] = true
		}
		after[sp.after] = append(after[sp.after], k)
	}
	d.hunkNotes = map[int]int{}
	head := -1
	for i, l := range d.src {
		if l.kind == '@' {
			head = i
		}
		if head >= 0 {
			d.hunkNotes[head] += len(after[i])
		}
	}
	d.lines = make([]diffLine, 0, len(d.src)+2*len(d.spots))
	d.refs = make([]rowRef, 0, cap(d.lines))
	rowOf := make([]int, len(d.src))
	for i, l := range d.src {
		rowOf[i] = len(d.lines)
		d.lines = append(d.lines, l)
		d.refs = append(d.refs, rowRef{src: i, spot: -1})
		for _, k := range after[i] {
			c := d.newCard(d.spots[k], d.wrapW)
			c.from, c.first = rowOf[max(d.spots[k].from, 0)], len(d.lines)
			d.cards = append(d.cards, c)
			for range c.rows {
				d.lines = append(d.lines, diffLine{kind: 'n'})
				d.refs = append(d.refs, rowRef{src: -1, spot: k})
			}
		}
	}
}

func (d *diffView) fit() {
	if d.measure != nil {
		d.w, d.h = d.measure()
	}
	if len(d.spots) > 0 && d.cardW() != d.wrapW {
		d.expand()
		if d.grow {
			d.node.H(d.contentH())
		}
	}
	d.ensureRows()
	d.clampTop()
}

func (d *diffView) total() int {
	if d.foot != "" {
		return len(d.lines) + 1
	}
	return len(d.lines)
}

func (d *diffView) contentH() float64 { return float64(d.total()) * diffRowH }

func (d *diffView) visibleRows() int {
	return int(math.Ceil(d.h/diffRowH)) + 1
}

func (d *diffView) ensureRows() {
	want := min(d.visibleRows(), d.total())
	for len(d.rows) < want {
		r := diffRow{
			old:  caution.Label("").FontSize(diffFont).Mono(),
			new:  caution.Label("").FontSize(diffFont).Mono(),
			sign: caution.Label("").FontSize(diffFont).Mono(),
			text: caution.Label("").FontSize(diffFont).Mono(),
			flag: icon("", 12, "$accent"),
			act:  caution.RichText().FontSize(12),
			mark: caution.Panel().W(0).Bg("$accent"),
		}
		r.oldCell = caution.Panel().Kids(r.old.Anchor(caution.A{Right: px(6), CenterY: px(-diffSeam / 2)}))
		r.newCell = caution.Panel().Kids(r.new.Anchor(caution.A{Right: px(6), CenterY: px(-diffSeam / 2)}))
		r.box = caution.Panel().H(diffRowH+diffSeam).Clips().Kids(r.oldCell, r.newCell, r.sign, r.text, r.act, r.mark, r.flag)
		d.rows = append(d.rows, r)
		d.rowsBox.Add(r.box)
	}
	for len(d.rows) > want {
		d.rows[len(d.rows)-1].box.Remove()
		d.rows = d.rows[:len(d.rows)-1]
	}
	g := d.gutterW()
	laid := [3]float64{float64(len(d.rows)), d.numW, g}
	if d.laid == laid {
		return
	}
	d.laid = laid
	for i, r := range d.rows {
		r.box.Anchor(caution.A{Left: px(0), Right: px(0), Top: px(float64(i) * diffRowH)})
		r.oldCell.Anchor(caution.A{Left: px(g), Top: px(0), Bottom: px(0)}).W(d.numW)
		r.newCell.Anchor(caution.A{Left: px(g + d.numW), Top: px(0), Bottom: px(0)}).W(d.numW)
		r.sign.Anchor(caution.A{Left: px(g + 2*d.numW + diffPadL), CenterY: px(-diffSeam / 2)})
		r.text.Anchor(caution.A{Left: px(g + 2*d.numW + diffPadL + 2*diffCharW), CenterY: px(-diffSeam / 2)})
		r.act.Anchor(caution.A{Right: px(diffBarW + 8), CenterY: px(-diffSeam / 2)})
		r.flag.Anchor(caution.A{Left: px(6), CenterY: px(-diffSeam / 2)})
		r.mark.Anchor(caution.A{Left: px(0), Top: px(0), Bottom: px(0)})
	}
	d.rowsBox.H(float64(len(d.rows)) * diffRowH)
}

func (d *diffView) maxTop() float64 { return max(0, d.contentH()-d.h) }

func (d *diffView) textCols() int {
	return max(8, int((d.w-d.gutterW()-2*d.numW-diffPadL-2*diffCharW-diffBarW)/diffCharW))
}

func (d *diffView) clampTop() {
	d.top = min(max(d.top, 0), d.maxTop())
	d.col = min(max(d.col, 0), max(0, d.widest-d.textCols()+4))
}

func (d *diffView) scrollBy(dx, dy float64) {
	top, col := d.top, d.col
	d.top += dy
	d.col += int(math.Round(dx / diffCharW))
	d.fit()
	if top != d.top || col != d.col {
		d.bind()
	}
}

func (d *diffView) first() int { return int(d.top / diffRowH) }

func (d *diffView) bind() {
	d.fit()
	first := d.first()
	d.rowsBox.Anchor(caution.A{Left: px(0), Right: px(0), Top: px(-math.Mod(d.top, diffRowH))})
	cols := d.textCols()
	for i, r := range d.rows {
		n := first + i
		switch {
		case n < len(d.lines):
			d.paint(r, d.lines[n], cols)
			d.decorate(r, n)
		case n == len(d.lines) && d.foot != "":
			d.paint(r, diffLine{kind: '~', text: d.foot}, cols)
			d.decorate(r, -1)
		default:
			d.paint(r, diffLine{kind: 0}, cols)
			d.decorate(r, -1)
		}
	}
	d.placeThumb()
	d.placeCards()
	d.placeTicks()
}

func (d *diffView) placeThumb() {
	ch := d.contentH()
	if ch <= d.h || d.h <= 0 {
		d.thumb.H(0)
		return
	}
	th := max(24, d.h*d.h/ch)
	y := (d.h - th) * d.top / d.maxTop()
	d.thumb.H(th).Anchor(caution.A{Right: px(1), Top: px(y)})
}

func lineNo(n int) string {
	if n <= 0 {
		return ""
	}
	return strconv.Itoa(n)
}

func diffStyle(kind byte) (bg, gutter, ink string) {
	switch kind {
	case '+':
		return "$diffAddBg", "$diffAdd", "$ink"
	case '-':
		return "$diffDelBg", "$diffDel", "$ink"
	case '@':
		return "$panelAlt", "$inkFaint", "$inkFaint"
	case '\\', '~':
		return "$codeBg", "$inkFaint", "$inkFaint"
	}
	return "$codeBg", "$inkFaint", "$ink"
}

func (d *diffView) paint(r diffRow, l diffLine, cols int) {
	bg, gutter, ink := diffStyle(l.kind)
	r.box.Bg(bg)
	old, nw, sign := lineNo(l.old), lineNo(l.new), ""
	text := l.text
	switch l.kind {
	case '+', '-':
		sign = string(l.kind)
	case '@', '~':
		old, nw = "", ""
	case 0, 'n':
		old, nw, text = "", "", ""
	}
	r.old.SetText(old).SetColor(gutter)
	r.new.SetText(nw).SetColor(gutter)
	r.sign.SetText(sign).SetColor(gutter)
	if l.kind == '@' || l.kind == '~' {
		r.text.SetText(sliceCols(text, 0, cols)).SetColor(ink)
		return
	}
	r.text.SetText(sliceCols(expandTabs(text), d.col, cols)).SetColor(ink)
}

func sliceCols(s string, from, n int) string {
	rs := []rune(s)
	if from >= len(rs) {
		return ""
	}
	rs = rs[from:]
	if len(rs) > n {
		return string(rs[:max(n-1, 0)]) + "…"
	}
	return string(rs)
}

func diffStat(added, deleted int) string {
	return fmt.Sprintf("+%d −%d", added, deleted)
}

func (d *diffView) decorate(r diffRow, n int) {
	flag, mark, acts := "", false, ""
	var marker []caution.Span
	if n >= 0 {
		ref := d.refs[n]
		switch {
		case ref.spot >= 0:
			mark = true
		case d.marked[ref.src]:
			mark = true
			if d.starts[ref.src] {
				flag = icNote
			}
		}
		if ref.src >= 0 && d.lines[n].kind == '@' {
			marker = noteSpans(d.hunkNotes[ref.src])
		}
		if d.selected(n) {
			r.box.Bg("$control")
		}
		for i, a := range d.rowActions(n) {
			if i > 0 {
				acts += actGap
			}
			acts += a.label
		}
	}
	r.flag.SetText(flag)
	if acts != "" && len(marker) > 0 {
		marker = append(marker, caution.Span{Text: actGap})
	}
	if acts != "" {
		marker = append(marker, caution.Span{Text: acts, Color: "$accent"})
	}
	r.act.SetSpans(marker...)
	if n >= 0 && d.lines[n].kind == '@' && len(marker) > 0 {
		room := spansW(marker, diffFont) + 2*diffPadL
		r.text.SetText(sliceCols(d.lines[n].text, 0, max(0, d.textCols()-int(math.Ceil(room/diffCharW)))))
	}
	if mark {
		r.mark.W(3)
	} else {
		r.mark.W(0)
	}
}

const actGap = "    "

func (d *diffView) rowActions(n int) []rowAction {
	if n < 0 || n >= len(d.refs) {
		return nil
	}
	ref := d.refs[n]
	if ref.spot >= 0 {
		return nil
	}
	if d.actions == nil {
		return nil
	}
	return d.actions(ref.src)
}

func (d *diffView) rowAt(y float64) int { return int((d.top + y) / diffRowH) }

func (d *diffView) hitAction(n int, x float64) func() {
	acts := d.rowActions(n)
	label := ""
	for i, a := range acts {
		if i > 0 {
			label += actGap
		}
		label += a.label
	}
	left := d.w - diffBarW - 8 - textW(label, 12, false)
	for _, a := range acts {
		w := textW(a.label, 12, false)
		if x >= left-4 && x <= left+w+4 {
			return a.run
		}
		left += w + textW(actGap, 12, false)
	}
	return nil
}

func isCode(l diffLine) bool { return l.kind == '+' || l.kind == '-' || l.kind == ' ' }

func (d *diffView) press(x, y float64) {
	if run := d.hitCard(x, y); run != nil {
		run()
		return
	}
	n := d.rowAt(y)
	if run := d.hitAction(n, x); run != nil {
		run()
		return
	}
	if n < len(d.lines) && isCode(d.lines[n]) {
		d.sel, d.dragging = [2]int{n, n}, true
	} else {
		d.sel, d.dragging = [2]int{-1, -1}, false
	}
	d.bind()
	if !d.dragging && d.onSelect != nil {
		d.onSelect(nil)
	}
}

func (d *diffView) drag(y float64) {
	if !d.dragging {
		return
	}
	n := min(max(d.rowAt(y), 0), len(d.lines)-1)
	if n != d.sel[1] {
		d.sel[1] = n
		d.bind()
	}
}

func (d *diffView) drop(y float64) {
	if !d.dragging {
		return
	}
	d.drag(y)
	d.dragging = false
	if d.onSelect != nil {
		d.onSelect(d.selection())
	}
}

func (d *diffView) selected(n int) bool {
	lo, hi := min(d.sel[0], d.sel[1]), max(d.sel[0], d.sel[1])
	return lo >= 0 && n >= lo && n <= hi && isCode(d.lines[n])
}

func (d *diffView) selection() []diffLine {
	var out []diffLine
	for n := range d.lines {
		if d.selected(n) {
			out = append(out, d.lines[n])
		}
	}
	return out
}

func (d *diffView) clearSelection() {
	d.sel, d.dragging = [2]int{-1, -1}, false
	d.bind()
}
