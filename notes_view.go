package main

import (
	"cmp"
	"fmt"
	"slices"
	"strings"

	caution "github.com/nullentropy/caution"

	"switchboard/platform"
	"switchboard/repo"
)

func onSide(l diffLine, side string) (int, bool) {
	switch {
	case side == "new" && (l.kind == '+' || l.kind == ' '):
		return l.new, true
	case side == "old" && (l.kind == '-' || l.kind == ' '):
		return l.old, true
	}
	return 0, false
}

func changeSpots(fd fileDiff, notes []placedNote) []noteSpot {
	var out []noteSpot
	for _, n := range notes {
		if n.Path != fd.path {
			continue
		}
		sp := noteSpot{id: n.ID, text: n.Text, side: n.Side, from: -1}
		for i, l := range fd.lines {
			if no, ok := onSide(l, n.Side); ok && no >= n.at && no <= n.last {
				if sp.from < 0 {
					sp.from = i
				}
				sp.after = i
			}
		}
		if sp.from >= 0 {
			out = append(out, sp)
		}
	}
	return out
}

func samePath(abs, rel string) bool {
	return abs == rel || strings.HasSuffix(abs, "/"+rel)
}

func inlineSpots(ds []fileDiff, notes []placedNote) ([]diffLine, []noteSpot, bool) {
	var lines []diffLine
	var spots []noteSpot
	more := false
	for _, d := range ds {
		if len(ds) > 1 {
			lines = append(lines, diffLine{kind: '@', text: shortPath(d.path)})
		}
		for _, n := range notes {
			if !samePath(d.path, n.Path) {
				continue
			}
			if sp, ok := matchNote(d.lines, n); ok {
				sp.from += len(lines)
				sp.after += len(lines)
				spots = append(spots, sp)
			}
		}
		lines = append(lines, d.lines...)
		more = more || d.more > 0
	}
	if len(lines) > inlineDiffMax {
		lines, more = lines[:inlineDiffMax], true
	}
	kept := spots[:0]
	for _, sp := range spots {
		if sp.after < len(lines) {
			kept = append(kept, sp)
		}
	}
	return lines, kept, more
}

func squash(s string) string { return strings.Join(strings.Fields(s), " ") }

func matchNote(lines []diffLine, n placedNote) (noteSpot, bool) {
	changed := byte('+')
	if n.Side == "old" {
		changed = '-'
	}
	want := n.Changed
	if len(want) == 0 {
		for k := range n.Lines {
			want = append(want, k)
		}
	}
	lo, hi := want[0], want[len(want)-1]
	core := make([]string, 0, hi-lo+1)
	for _, s := range n.Lines[lo : hi+1] {
		core = append(core, squash(repo.ClipBytes(s, changeLimits.lineBytes)))
	}
	var run []int
	try := func() (noteSpot, bool) {
		for i := 0; i+len(core) <= len(run); i++ {
			ok := true
			for k, s := range core {
				l := lines[run[i+k]]
				if squash(l.text) != s || slices.Contains(want, lo+k) && l.kind != changed {
					ok = false
					break
				}
			}
			if ok {
				return noteSpot{id: n.ID, text: n.Text, side: n.Side, from: run[i], after: run[i+len(core)-1]}, true
			}
		}
		return noteSpot{}, false
	}
	for i, l := range lines {
		if l.kind == '@' {
			if sp, ok := try(); ok {
				return sp, true
			}
			run = run[:0]
			continue
		}
		if _, ok := onSide(l, n.Side); ok {
			run = append(run, i)
		}
	}
	return try()
}

func (a *Agent) SetNotesHidden(on bool) {
	a.mu.Lock()
	a.Meta.NotesHidden = on
	a.mu.Unlock()
	a.hub.save()
	a.hub.each(func(v *View) { v.s.Update(func() { v.changesReady(a) }) })
}

func (p *changesPane) toggleNotes() {
	a := p.f.a
	a.SetNotesHidden(!a.Snapshot().Meta.NotesHidden)
	p.c, p.have = p.f.v.hub.changesOf(a)
	p.render()
}

func (p *changesPane) drawNotesButton() {
	p.notesBtn.Clear()
	n := len(p.c.notes)
	hidden := p.f.a.Snapshot().Meta.NotesHidden
	w := 0.0
	if n > 0 || hidden {
		label := "Hide notes"
		if hidden {
			label = fmt.Sprintf("Show notes (%d)", n)
		}
		row := caution.HStack().Gap(6).Align("center").Anchor(fill())
		if order := p.noteOrder(); len(order) > 0 {
			at := noteCount(len(order))
			if i := p.noteAt(order); i >= 0 {
				at = fmt.Sprintf("Note %d of %d", i+1, len(order))
			}
			atW := textW(fmt.Sprintf("Note %d of %d", len(order), len(order)), 12, false) + 8
			row.Kids(
				arrowButton("↑", "Previous note ("+platform.ShiftLabel+"N)", func() { p.nextNote(-1) }),
				caution.Panel().W(atW).H(28).Kids(
					caution.Label(at).FontSize(12).Color("$inkDim").Anchor(caution.A{CenterX: px(0), CenterY: px(0)})),
				arrowButton("↓", "Next note (N)", func() { p.nextNote(1) }),
				caution.Panel().W(4),
			)
			w += 28 + atW + 28 + 4 + 4*6
		}
		btnW := textW(label, 13, false) + 28
		row.Add(caution.Panel().W(btnW).H(28).Kids(
			caution.Button(label).Tip("Notes the agent wrote on why it changed these lines").OnClick(p.toggleNotes).Anchor(fill())))
		w += btnW
		p.notesBtn.Add(row)
	}
	p.notesBtn.W(w)
	p.titles.Anchor(caution.A{Left: px(58), Right: px(w + 110), CenterY: px(0)})
}

func noteCount(n int) string {
	if n == 1 {
		return "1 note"
	}
	return fmt.Sprintf("%d notes", n)
}

func noteBadgeW(n int) float64 {
	if n == 0 {
		return 0
	}
	return textW(fmt.Sprint(n), 11, false) + 28
}

func (p *changesPane) noteBadge(path string, n int) *caution.Node {
	if n == 0 {
		return caution.Panel().W(0)
	}
	bg, ink, tip := "$accent", "$bg", noteCount(n)+" from the agent. Click to go to the first."
	if p.f.a.Snapshot().Meta.NotesHidden {
		bg, ink, tip = "$control", "$inkFaint", noteCount(n)+" from the agent, hidden"
	}
	return caution.Panel().W(noteBadgeW(n)).H(18).Radius(9).Bg(bg).Kids(
		caution.HStack().Gap(4).Align("center").Anchor(caution.A{CenterX: px(0), CenterY: px(0)}).Kids(
			icon(icNote, 11, ink),
			caution.Label(fmt.Sprint(n)).FontSize(11).Weight(700).Color(ink)),
		caution.Glass().HoverFill("$hover").Anchor(fill()).Tip(tip).OnPick(func(_, _ float64, _ *caution.Node) { p.firstNote(path) }))
}

func (p *changesPane) spots(fd fileDiff) []noteSpot {
	if p.f.a.Snapshot().Meta.NotesHidden {
		return nil
	}
	return changeSpots(fd, p.c.notes)
}

func (f *focusView) inlineNotes(ds []fileDiff) []placedNote {
	if len(ds) == 0 {
		return nil
	}
	if f.a.Snapshot().Meta.NotesHidden {
		return nil
	}
	c, ok := f.v.hub.changesOf(f.a)
	if !ok {
		return nil
	}
	return c.notes
}

func (f *focusView) refreshInline() {
	es := f.a.Snapshot().Entries
	for i := range f.shown {
		sh := &f.shown[i]
		if sh.stat != nil && i < len(es) && len(es[i].Diff) > 0 {
			f.showStat(sh, es[i])
		}
		if sh.open && sh.isDiff && i < len(es) {
			sh.detail.Remove()
			f.showDiff(sh, es[i])
		}
	}
}

const icNote = "\ue117"

func noteSpans(n int) []caution.Span {
	if n == 0 {
		return nil
	}
	return []caution.Span{{Text: "  "}, {Text: icNote, Font: "Lucide", Color: "$accent"}, {Text: fmt.Sprintf(" %d", n), Color: "$accent"}}
}

func noteSpansW(n int, size float64) float64 {
	if n == 0 {
		return 0
	}
	return textW("  ", size, false) + size + textW(fmt.Sprintf(" %d", n), size, false)
}

func notesIn(notes []placedNote, path string) int {
	n := 0
	for _, p := range notes {
		if p.Path == path {
			n++
		}
	}
	return n
}

func (f *focusView) editNoteCount(ds []fileDiff) int {
	if len(ds) == 0 || f.a == f.v.hub.Dispatcher {
		return 0
	}
	c, ok := f.v.hub.changesOf(f.a)
	if !ok {
		return 0
	}
	_, spots, _ := inlineSpots(ds, c.notes)
	return len(spots)
}

func (v *View) nextNote(dir int) {
	if v.focus != nil && v.focus.chg != nil && v.focus.chg.isOpen() {
		v.focus.chg.nextNote(dir)
	}
}

type noteRef struct{ path, id string }

func (p *changesPane) noteOrder() []noteRef {
	var out []noteRef
	for _, fd := range p.c.files {
		spots := p.spots(fd)
		slices.SortStableFunc(spots, func(a, b noteSpot) int { return cmp.Compare(a.after, b.after) })
		for _, sp := range spots {
			out = append(out, noteRef{fd.path, sp.id})
		}
	}
	return out
}

func (p *changesPane) noteAt(order []noteRef) int {
	return slices.Index(order, noteRef{p.sel, p.dv.focus})
}

func (p *changesPane) nextNote(dir int) {
	order := p.noteOrder()
	if len(order) == 0 {
		return
	}
	i := p.noteAt(order)
	if i >= 0 {
		p.goToNote(order[(i+dir+len(order))%len(order)])
		return
	}
	here := p.find(p.sel)
	next := slices.IndexFunc(order, func(r noteRef) bool { return p.find(r.path) >= here })
	if next < 0 {
		next = len(order)
	}
	if dir < 0 {
		next += len(order) - 1
	}
	p.goToNote(order[next%len(order)])
}

func (p *changesPane) firstNote(path string) {
	order := p.noteOrder()
	i := slices.IndexFunc(order, func(r noteRef) bool { return r.path == path })
	if i < 0 {
		p.pick(path)
		return
	}
	p.goToNote(order[i])
}

func (p *changesPane) goToNote(r noteRef) {
	if r.path != p.sel {
		p.pick(r.path)
		if row := p.rows[r.path]; row != nil {
			row.Reveal()
		}
	}
	p.dv.reveal(r.id)
	p.drawNotesButton()
}
