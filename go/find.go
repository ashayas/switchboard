package main

import (
	"fmt"
	"strings"
	"unicode"
	"unicode/utf8"

	caution "github.com/nullentropy/caution"

	"switchboard/platform"
)

const icClose = "\ue1b2"

const (
	findMinRunes = 2
	findNear     = 30
)

type findHit struct{ entry, n int }

type findBar struct {
	f            *focusView
	box, field   *caution.Node
	count        *caution.Node
	on           bool
	q            string
	cleared      int
	spans        map[int][]caution.Span
	lows         map[int]string
	ranges       map[int][][2]int
	hits         []findHit
	cur          int
	painted      map[int]string
	linker       *fileLinker
	searchedUpTo int
}

func newFindBar(f *focusView) *findBar {
	b := &findBar{f: f, painted: map[int]string{}}
	b.field = caution.TextField("").Placeholder("Find in this session").NavKeys(true).Debounce(0)
	b.field.OnInput(b.search)
	b.field.OnSubmit(func(string) { b.step(1) })
	b.field.OnNav(func(d int) { b.step(d) })
	b.field.OnDismiss(b.close)
	b.count = caution.Label("").FontSize(12).Color("$inkFaint")
	b.box = caution.Panel().Dock("top").H(0).Bg("$panelAlt").Clips().Kids(
		caution.HStack().Gap(10).Align("center").Anchor(caution.A{Left: px(24), Right: px(24), CenterY: px(0)}).Kids(
			icon(icSearch, 14, "$inkFaint"),
			b.field.Fill(1),
			b.count,
			arrowButton("↑", "Previous match ("+platform.ShiftLabel+platform.ModLabel+"G)", func() { b.step(-1) }),
			arrowButton("↓", "Next match ("+platform.ModLabel+"G)", func() { b.step(1) }),
			iconButton(icClose, "Close (Esc)", b.close),
		),
		caution.Panel().H(1).Bg("$edgeSoft").Anchor(caution.A{Left: px(0), Right: px(0), Bottom: px(0)}),
	)
	return b
}

func (b *findBar) open() {
	if !b.on {
		b.on = true
		b.box.H(44)
		b.warm()
	}
	b.field.Focus()
}

func (b *findBar) reset(snap Snapshot) {
	if snap.Cleared != b.cleared || b.spans == nil {
		b.cleared = snap.Cleared
		b.spans = map[int][]caution.Span{}
		b.lows = map[int]string{}
		b.linker = newFileLinker(snap.Meta)
	}
}

func (b *findBar) warm() {
	snap := b.f.a.Snapshot()
	b.reset(snap)
	if len(b.lows) >= len(snap.Entries) {
		return
	}
	cleared, linker, es := snap.Cleared, b.linker, snap.Entries
	index := func() ([][]caution.Span, []string) {
		spans, lows := make([][]caution.Span, len(es)), make([]string, len(es))
		for i, e := range es {
			spans[i] = entrySpans(e, linker)
			lows[i] = lowerText(spans[i])
		}
		return spans, lows
	}
	keep := func(spans [][]caution.Span, lows []string) {
		if b.cleared != cleared || b.spans == nil {
			return
		}
		for i := range lows {
			if _, ok := b.lows[i]; !ok {
				b.spans[i], b.lows[i] = spans[i], lows[i]
			}
		}
	}
	if b.f.v.s == nil {
		keep(index())
		return
	}
	go func() {
		spans, lows := index()
		b.f.v.s.Update(func() { keep(spans, lows) })
	}()
}

func (b *findBar) short() bool { return utf8.RuneCountInString(b.q) < findMinRunes }

func (b *findBar) close() {
	if !b.on {
		return
	}
	b.on = false
	b.box.H(0)
	b.unpaint()
	b.q, b.hits = "", nil
	b.field.SetValue("")
	b.count.SetText("")
	b.f.composer.Focus()
}

func (b *findBar) search(q string) {
	b.q = strings.TrimSpace(q)
	b.collect()
	b.cur = len(b.hits) - 1
	b.paint()
	if !b.short() {
		b.reveal()
	}
}

func (b *findBar) refresh() {
	if !b.on || b.q == "" {
		return
	}
	snap := b.f.a.Snapshot()
	if snap.Cleared == b.cleared && len(snap.Entries) == b.searchedUpTo {
		return
	}
	keep := findHit{-1, -1}
	if b.cur >= 0 && b.cur < len(b.hits) {
		keep = b.hits[b.cur]
	}
	b.collect()
	b.cur = len(b.hits) - 1
	for i, h := range b.hits {
		if h == keep {
			b.cur = i
		}
	}
	b.paint()
}

func (b *findBar) collect() {
	snap := b.f.a.Snapshot()
	b.reset(snap)
	b.ranges = map[int][][2]int{}
	b.hits = nil
	b.searchedUpTo = len(snap.Entries)
	if b.q == "" {
		return
	}
	needle := strings.Map(unicode.ToLower, b.q)
	for i, e := range snap.Entries {
		low, ok := b.lows[i]
		if !ok {
			b.spans[i] = entrySpans(e, b.linker)
			low = lowerText(b.spans[i])
			b.lows[i] = low
		}
		rs := findIn(low, needle)
		if len(rs) == 0 {
			continue
		}
		b.ranges[i] = rs
		for n := range rs {
			b.hits = append(b.hits, findHit{i, n})
		}
	}
}

func (b *findBar) step(d int) {
	if len(b.hits) == 0 || b.short() {
		return
	}
	b.cur = (b.cur + d + len(b.hits)) % len(b.hits)
	b.paint()
	b.reveal()
}

func (b *findBar) reveal() {
	if b.cur < 0 || b.cur >= len(b.hits) {
		return
	}
	f := b.f
	h := b.hits[b.cur]
	for f.from > h.entry && len(f.earlier) > 0 {
		f.showEarlier()
		clear(b.painted)
		b.paint()
	}
	if h.entry < len(f.shown) && f.shown[h.entry].text != nil {
		f.shown[h.entry].text.Reveal()
	}
}

func (b *findBar) unpaint() {
	for i := range b.painted {
		b.restore(i)
	}
	clear(b.painted)
}

func (b *findBar) paint() {
	switch {
	case b.q == "":
		b.count.SetText("")
	case len(b.hits) == 0:
		b.count.SetText("No matches")
	case b.short() && len(b.hits) == 1:
		b.count.SetText("1 match")
	case b.short():
		b.count.SetText(fmt.Sprintf("%d matches", len(b.hits)))
	default:
		b.count.SetText(fmt.Sprintf("%d of %d", b.cur+1, len(b.hits)))
	}
	current := findHit{-1, -1}
	if b.cur >= 0 && b.cur < len(b.hits) && !b.short() {
		current = b.hits[b.cur]
	}
	near := func(i int) bool {
		_, hit := b.ranges[i]
		return hit && current.entry >= 0 && i >= current.entry-findNear && i <= current.entry+findNear
	}
	for i := range b.painted {
		if !near(i) {
			b.restore(i)
			delete(b.painted, i)
		}
	}
	for i, rs := range b.ranges {
		if !near(i) || i >= len(b.f.shown) || b.f.shown[i].text == nil {
			continue
		}
		cur := -1
		if current.entry == i {
			cur = current.n
		}
		key := fmt.Sprint(cur, rs)
		if b.painted[i] == key {
			continue
		}
		b.f.shown[i].text.SetSpans(markSpans(b.f.shown[i].spans, rs, cur)...)
		b.painted[i] = key
	}
}

func (b *findBar) restore(i int) {
	if i < len(b.f.shown) && b.f.shown[i].text != nil {
		b.f.shown[i].text.SetSpans(b.f.shown[i].spans...)
	}
}

func entrySpans(e Entry, l *fileLinker) []caution.Span {
	switch e.Kind {
	case EntryUser:
		text := e.Text
		if e.From == "switchboard" {
			text = strings.TrimSpace(strings.TrimPrefix(text, "[switchboard]"))
		}
		if text == "" {
			return nil
		}
		return []caution.Span{{Text: text}}
	case EntryAssistant:
		return l.markdown(e.Text)
	case EntryError:
		return []caution.Span{{Text: e.Text, Mono: true}}
	}
	return nil
}

func findRanges(spans []caution.Span, q string) [][2]int {
	return findIn(lowerText(spans), strings.Map(unicode.ToLower, q))
}

func lowerText(spans []caution.Span) string {
	var sb strings.Builder
	for _, sp := range spans {
		sb.WriteString(strings.Map(unicode.ToLower, sp.Text))
	}
	return sb.String()
}

func findIn(low, needle string) [][2]int {
	if needle == "" {
		return nil
	}
	n := utf8.RuneCountInString(needle)
	var out [][2]int
	at, runes := 0, 0
	for {
		k := strings.Index(low[at:], needle)
		if k < 0 {
			return out
		}
		runes += utf8.RuneCountInString(low[at : at+k])
		out = append(out, [2]int{runes, runes + n})
		runes += n
		at += k + len(needle)
	}
}

func markSpans(spans []caution.Span, ranges [][2]int, cur int) []caution.Span {
	var out []caution.Span
	at, ri := 0, 0
	for _, sp := range spans {
		r := []rune(sp.Text)
		lo, hi := at, at+len(r)
		for p := lo; p < hi; {
			for ri < len(ranges) && ranges[ri][1] <= p {
				ri++
			}
			piece := sp
			end := hi
			switch {
			case ri < len(ranges) && ranges[ri][0] <= p:
				end = min(hi, ranges[ri][1])
				piece.Bg, piece.Color = "$needBg", "$ink"
				if ri == cur {
					piece.Bg, piece.Color = "$stNeed", "$bg"
				}
			case ri < len(ranges):
				end = min(hi, ranges[ri][0])
			}
			piece.Text = string(r[p-lo : end-lo])
			out = append(out, piece)
			p = end
		}
		at = hi
	}
	return out
}

func arrowButton(arrow, tip string, fn func()) *caution.Node {
	return caution.Panel().W(28).H(28).Radius(7).Bg("$panelAlt").Border("$edgeSoft", 1).Kids(
		caution.Label(arrow).FontSize(14).Color("$inkDim").Anchor(caution.A{CenterX: px(0), CenterY: px(0)}),
		caution.Glass().Anchor(fill()).Tip(tip).OnPick(func(_, _ float64, _ *caution.Node) { fn() }),
	)
}
