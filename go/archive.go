package main

import (
	"cmp"
	"fmt"
	"slices"
	"strings"
	"time"

	caution "github.com/nullentropy/caution"
)

func (h *Hub) Archived() []*Agent {
	h.mu.Lock()
	defer h.mu.Unlock()
	return append([]*Agent(nil), h.archived...)
}

func (h *Hub) isArchived(a *Agent) bool {
	h.mu.Lock()
	defer h.mu.Unlock()
	return slices.Contains(h.archived, a)
}

func (h *Hub) Archive(a *Agent) {
	if a == h.Dispatcher {
		return
	}
	h.wrapUp(a, "archived", func() { h.archive(a) }, false)
}

func (h *Hub) archive(a *Agent) {
	a.halt()
	h.mu.Lock()
	i := slices.Index(h.agents, a)
	if i < 0 {
		h.mu.Unlock()
		return
	}
	h.agents = slices.Delete(h.agents, i, i+1)
	h.archived = append(h.archived, a)
	delete(h.drafts, a)
	m, br := h.mcp, h.browser
	h.mu.Unlock()
	a.mu.Lock()
	a.Meta.Archived = time.Now()
	a.mu.Unlock()
	if m != nil {
		m.forget(a)
	}
	if br != nil {
		go br.close(a)
	}
	h.save()
	h.each(func(v *View) {
		v.agentRemoved(a)
		v.archivedChanged()
	})
}

func (h *Hub) archiveInBulk(a *Agent) bool {
	a.skipIdleReflection()
	h.Archive(a)
	return h.isArchived(a)
}

func (h *Hub) ArchiveGoal(name string, byUser bool) int {
	list := h.goalSessions(name)
	dispatched := slices.ContainsFunc(list, func(a *Agent) bool { return reportsToDispatcher(a.Snapshot().Meta.Parent) })
	n := 0
	for _, a := range list {
		if h.archiveInBulk(a) {
			n++
		}
	}
	if n == len(list) {
		h.mu.Lock()
		delete(h.doneGoals, name)
		h.mu.Unlock()
	}
	h.save()
	h.each(func(v *View) { v.goalsChanged() })
	if byUser && dispatched {
		h.mu.Lock()
		h.reports = append(h.reports, fmt.Sprintf("%s: the user archived the goal and its sessions.", name))
		h.mu.Unlock()
		h.flushReports()
	}
	return n
}

func (h *Hub) Restore(a *Agent) bool {
	h.readArchived(a)
	h.mu.Lock()
	i := slices.Index(h.archived, a)
	if i < 0 {
		h.mu.Unlock()
		return false
	}
	h.archived = slices.Delete(h.archived, i, i+1)
	h.agents = append(h.agents, a)
	h.mu.Unlock()
	a.mu.Lock()
	a.Meta.Archived = time.Time{}
	a.State, a.Activity = Ended, ""
	goal := a.Meta.Goal
	a.mu.Unlock()
	h.reopenGoal(goal)
	go a.refreshBranch()
	h.save()
	h.each(func(v *View) {
		v.agentAdded(a)
		v.archivedChanged()
	})
	return true
}

func (h *Hub) readArchived(a *Agent) {
	m := a.Snapshot().Meta
	if _, ok := a.drv.(claudeDriver); !ok || !m.Launched {
		return
	}
	a.mu.Lock()
	n := len(a.Entries)
	a.mu.Unlock()
	if n > 0 {
		return
	}
	b, err := claudeTranscript(h, m)
	if err != nil {
		return
	}
	a.event(func() bool {
		if len(a.Entries) > 0 {
			return false
		}
		claudeReplay(a, b)
		return true
	})
}

func (v *View) archiveSession(a *Agent) {
	if a == v.hub.Dispatcher {
		return
	}
	s := a.Snapshot()
	if finished(s.State) && !a.reflecting() && !a.reflectsOnEnd() {
		go v.hub.Archive(a)
		v.toast("Archived " + s.Meta.Title + ".")
		return
	}
	text := "This stops its process and takes it off the wall. Its conversation and worktree stay, and Archived sessions can restore it."
	if a.reflecting() {
		text = "It is writing what it learned to memory. Archiving it waits for that, then stops it and takes it off the wall."
	} else if a.reflectsOnEnd() {
		text = "It first takes up to 2 minutes to write what it learned to memory, then stops and leaves the wall. Archived sessions can restore it."
	}
	v.showDialog(caution.Dialog("Archive "+s.Meta.Title+"?").CardSize(440, 170).Kids(
		caution.Label(text).FontSize(13).Color("$inkDim").Wrap().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16)}),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(20)}).Kids(
			caution.Button("Cancel").OnClick(v.closeDialog),
			caution.Button("Archive").Primary().OnClick(func() { v.closeDialog(); go v.hub.Archive(a) }),
		),
	))
}

func (v *View) openArchived() {
	if v.archScreen == nil {
		v.archField = caution.TextField("").Placeholder("Search titles and prompts").
			OnInput(func(q string) { v.archQuery = q; v.drawArchived() })
		v.archList = caution.VStack().Gap(8).Pad(wallPad).Align("stretch").
			Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)})
		v.archScreen = caution.Panel().Bg("$bg").Anchor(fill()).Kids(caution.DockPanel().Anchor(fill()).Kids(
			caution.Panel().Dock("top").H(56).Kids(
				caution.HStack().Gap(12).Align("center").Anchor(caution.A{Left: px(wallPad), CenterY: px(0)}).Kids(
					caution.Button("Back").Tip("Back to the wall (Esc)").OnClick(v.closeArchived),
					icon(icArchive, 16, "$inkDim"),
					caution.Label("Archived sessions").FontSize(15).Weight(650),
				),
				caution.HStack().Gap(8).Align("center").W(320).Anchor(caution.A{Right: px(wallPad), CenterY: px(0)}).Kids(
					icon(icSearch, 14, "$inkFaint"),
					v.archField.Fill(1),
				),
				caution.Panel().H(1).Bg("$edgeSoft").Anchor(caution.A{Left: px(0), Right: px(0), Bottom: px(0)}),
			),
			caution.Panel().Kids(
				caution.Glass().Anchor(fill()).OnPick(func(_, _ float64, _ *caution.Node) {}),
				caution.Scroll().Anchor(fill()).Kids(v.archList),
			),
		))
	}
	v.closeFocus()
	v.closeDoneGoals()
	v.archChecked = nil
	v.drawArchived()
	if v.archScreen.Parent() == nil {
		v.field.Add(v.archScreen)
	}
	v.archField.Focus()
}

func (v *View) closeArchived() {
	if v.archScreen != nil {
		v.archScreen.Remove()
	}
}

func (v *View) archivedOpen() bool { return v.archScreen != nil && v.archScreen.Parent() != nil }

func (v *View) archivedChanged() {
	v.s.Update(func() {
		if f := v.focus; f != nil && f.archived && !v.hub.isArchived(f.a) {
			a := f.a
			f.archived = false
			v.closeFocus()
			if v.tiles[a] != nil {
				v.openFocus(a)
			} else {
				v.openArchived()
			}
		}
		v.layoutWall()
		if v.archivedOpen() {
			v.drawArchived()
		}
	})
}

func newestArchived(list []*Agent) []Snapshot {
	out := make([]Snapshot, 0, len(list))
	for _, a := range list {
		out = append(out, a.Snapshot())
	}
	slices.SortStableFunc(out, func(x, y Snapshot) int { return y.Meta.Archived.Compare(x.Meta.Archived) })
	return out
}

type archRow struct {
	node, text, where, snip, left, ago *caution.Node
	title, shown                       string
}

func (v *View) drawArchived() {
	list := v.hub.Archived()
	if len(list) == 0 {
		v.archRows = nil
		if v.archEmpty == nil {
			v.archEmpty = caution.VStack().Gap(6).Align("center").Pad(60).Kids(
				icon(icArchive, 32, "$inkFaint"),
				caution.Label("No archived sessions").FontSize(17).Weight(650),
				caution.Label("Right-click a session on the wall and choose Archive to put it here.").FontSize(13).Color("$inkDim"),
			)
		}
		setKids(v.archList, []*caution.Node{v.archEmpty})
		return
	}
	byID := map[string]*Agent{}
	for _, a := range list {
		byID[a.Snapshot().Meta.ID] = a
	}
	now := time.Now()
	words := searchWords(v.archQuery)
	rows := map[*Agent]*archRow{}
	var kids []*caution.Node
	for _, s := range newestArchived(list) {
		ok, snip := searchSession(s, words)
		if !ok {
			continue
		}
		a, m := byID[s.Meta.ID], s.Meta
		r := v.archRows[a]
		if r == nil || r.title != m.Title {
			r = v.archRow(a, m)
		}
		left, color := v.archLeftLabel(a, m)
		r.where.SetText(archWhere(s))
		r.left.SetText(left).Color(color)
		r.ago.SetText("Archived " + agoLabel(m.Archived, now))
		r.showSnippet(snip)
		rows[a] = r
		kids = append(kids, r.node)
	}
	v.archRows = rows
	if len(kids) == 0 {
		kids = append(kids, caution.VStack().Gap(6).Align("center").Pad(60).Kids(
			icon(icSearch, 32, "$inkFaint"),
			caution.Label("No archived sessions match").FontSize(17).Weight(650),
			caution.Label(clip(strings.TrimSpace(v.archQuery), 80)).FontSize(13).Color("$inkDim"),
		))
	}
	setKids(v.archList, kids)
}

func (r *archRow) showSnippet(s string) {
	if s == r.shown {
		return
	}
	r.shown = s
	r.snip.Remove()
	if s == "" {
		r.node.H(60)
		return
	}
	r.snip.SetText(s)
	r.text.Add(r.snip)
	r.node.H(80)
}

func archWhere(s Snapshot) string {
	m := s.Meta
	where := shortPathOn(m.Host, m.Cwd)
	if h := tileHost(m); h != "" {
		where = h + ": " + where
	}
	if b := cmp.Or(s.Branch, m.WorkBranch); b != "" {
		where += "  ·  " + b
	}
	if m.Goal != "" {
		where = m.Goal + "  ·  " + where
	}
	return where
}

func (v *View) archRow(a *Agent, m Meta) *archRow {
	r := &archRow{
		title: m.Title,
		where: caution.Label("").FontSize(12).Color("$inkDim"),
		snip:  caution.Label("").FontSize(12).Color("$inkFaint"),
		left:  caution.Label("").FontSize(12),
		ago:   caution.Label("").FontSize(12).Color("$inkDim"),
	}
	r.text = caution.VStack().Gap(4).Fill(1).Clips().Kids(
		caution.Label(clip(m.Title, 60)).FontSize(14).Weight(620),
		r.where,
	)
	r.node = caution.Panel().H(60).Bg("$panel").Radius(10).Border("$edgeSoft", 1).Clips().Kids(
		caution.Glass().HoverFill("$hover").Anchor(fill()).Tip(m.Title+"  ·  Read this session").
			OnPick(func(_, _ float64, _ *caution.Node) { v.openArchivedSession(a) }),
		caution.HStack().Gap(12).Align("center").Anchor(caution.A{Left: px(16), Right: px(12), CenterY: px(0)}).Kids(
			icon(icArchive, 15, "$inkFaint"),
			r.text,
			r.left,
			r.ago,
			caution.Button("Restore").Tip("Put "+m.Title+" back on the wall").OnClick(func() { go v.hub.Restore(a) }),
			caution.Button("Remove").OnClick(func() { v.confirmRemove(a) }),
		),
	)
	return r
}

func (v *View) archLeftLabel(a *Agent, m Meta) (string, string) {
	if m.Worktree == "" {
		return "", "$inkFaint"
	}
	if !v.archChecked[a] {
		if v.archChecked == nil {
			v.archChecked = map[*Agent]bool{}
		}
		v.archChecked[a] = true
		go func() {
			l, err := worktreeLeftovers(m)
			switch {
			case err != nil:
				l = "Worktree could not be checked"
			case l == "":
				l = "Worktree merged or pushed"
			default:
				l = "Worktree has " + l
			}
			v.s.Update(func() {
				if v.archLeft == nil {
					v.archLeft = map[*Agent]string{}
				}
				v.archLeft[a] = l
				if v.archivedOpen() {
					v.drawArchived()
				}
			})
		}()
	}
	left, ok := v.archLeft[a]
	if !ok {
		left = "Checking its worktree…"
	}
	if left == "Worktree merged or pushed" || left == "Checking its worktree…" {
		return left, "$inkFaint"
	}
	return left, "$stNeed"
}

func (v *View) openArchivedSession(a *Agent) {
	v.closeArchived()
	go func() {
		v.hub.readArchived(a)
		v.s.Update(func() {
			if v.hub.isArchived(a) {
				v.showFocus(a)
			}
		})
	}()
}

func (v *View) syncEmptyArchived() {
	if v.emptyArch == nil {
		return
	}
	n := len(v.hub.Archived())
	label := fmt.Sprintf("%d archived sessions", n)
	if n == 1 {
		label = "1 archived session"
	}
	if n == 0 {
		label = ""
	}
	if label == v.emptyArchLabel {
		return
	}
	v.emptyArchLabel = label
	v.emptyArch.Clear()
	if n > 0 {
		v.emptyArch.Add(caution.Button(label).Tip("Show the archived sessions").OnClick(v.openArchived))
	}
}
