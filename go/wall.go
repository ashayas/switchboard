package main

import (
	"cmp"
	"fmt"
	"math"
	"slices"
	"sort"
	"strings"
	"time"

	caution "github.com/nullentropy/caution"
	"github.com/nullentropy/caution/terminal/gfx"

	"switchboard/host"
	"switchboard/platform"
)

type section struct {
	key, title string
	head, body *caution.Node
	count      *caution.Node
	node       *caution.Node
	more       *caution.Node
	moreText   *caution.Node
	slot       wallSlot
	inbox      bool
	shown      bool
}

type wallSlot struct{ box, gap *caution.Node }

func newWallSlot() wallSlot {
	return wallSlot{caution.VStack().Gap(26).Align("stretch"), caution.Panel().H(0)}
}

func setKids(n *caution.Node, want []*caution.Node) {
	keep := map[*caution.Node]bool{}
	for _, k := range want {
		keep[k] = true
	}
	for _, k := range n.Children() {
		if !keep[k] {
			k.Remove()
		}
	}
	for i, k := range want {
		if kids := n.Children(); i >= len(kids) || kids[i] != k {
			n.Insert(i, k)
		}
	}
}

var stateWords = map[string]string{
	"need": "Needs you", "work": "Working", "bg": "Background work", "wait": "Waiting for limit",
	"fail": "Failed", "int": "Interrupted", "done": "Done", "ended": "Ended",
}

var stateHelp = map[string]string{
	"bg":    "Its turn is over, but helpers or commands it started are still running. Each one wakes it when it finishes.",
	"wait":  "A usage limit stopped its turn. Switchboard resumes it when the limit resets.",
	"ended": "You or the dispatcher stopped it. A message picks it up again.",
}

var wallSections = func() []struct{ key, title string } {
	var out []struct{ key, title string }
	for _, k := range uiGroups {
		out = append(out, struct{ key, title string }{k, stateWords[k]})
	}
	return out
}()

func groupOf(s State) string {
	switch s {
	case NeedsYou:
		return "need"
	case Working, Starting:
		return "work"
	case Done:
		return "done"
	case Failed:
		return "fail"
	case Interrupted:
		return "int"
	case Waiting:
		return "wait"
	case Background:
		return "bg"
	}
	return "ended"
}

func miniGroup(g string) bool { return g == "done" || g == "ended" }

func (v *View) buildWall() *caution.Node {
	v.wallPark = caution.Panel().H(wallParkH)
	v.goals = caution.VStack().Gap(8).Align("start")
	v.goalChips, v.goalLines = nil, nil
	v.notesSlot, v.goalsSlot = newWallSlot(), newWallSlot()
	v.filterSlot = wallSlot{caution.VStack().Gap(16).Align("stretch"), caution.Panel().H(0)}
	v.sections = nil
	for _, sc := range wallSections {
		s := &section{key: sc.key, title: sc.title, inbox: sc.key == "need", slot: newWallSlot()}
		s.count = caution.Label("").FontSize(11).Weight(600).Color("$inkFaint")
		s.head = caution.HStack().Gap(8).Align("center").Kids(
			caution.Label(strings.ToUpper(sc.title)).FontSize(11).Weight(650).Color("$inkDim"),
			s.count,
			caution.Panel().Fill(1),
		)
		if help := stateHelp[sc.key]; help != "" {
			s.head.Tip(help)
		}
		if s.inbox {
			s.head.Add(hints([][2]string{{"A  " + platform.ModLabel + "Y", "allow"}, {"D  " + platform.ShiftLabel + platform.ModLabel + "D", "deny"}, {platform.ShiftLabel + "A  " + platform.ShiftLabel + platform.ModLabel + "Y", "always"}, {platform.ModLabel + "J", "next"}, {"Enter", "open"}}))
		}
		switch {
		case s.inbox:
			s.body = caution.VStack().Gap(8).Align("stretch")
			s.moreText = caution.Label("").FontSize(13).Color("$inkDim")
			s.more = caution.Panel().H(40).Bg("$panel").Radius(10).Border("$edgeSoft", 1).Kids(
				caution.Glass().HoverFill("$hover").Anchor(fill()).OnPick(func(_, _ float64, _ *caution.Node) { v.nextWaiting() }),
				caution.HStack().Gap(8).Align("center").Anchor(caution.A{Left: px(16), CenterY: px(0)}).Kids(
					s.moreText, kbd(platform.ModLabel+"J")),
			)
		case miniGroup(sc.key):
			s.body = caution.Grid(gridCols(v.cols + 1)).ColGap(10).RowGap(10)
		default:
			s.body = caution.Grid(gridCols(v.cols)).ColGap(gap).RowGap(gap)
		}
		s.node = caution.VStack().Gap(10).Align("stretch").Kids(s.head, s.body)
		v.sections = append(v.sections, s)
	}
	v.wallStack = caution.VStack().Pad(wallPad).Gap(0).Align("stretch").
		Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)}).
		Kids(v.filterSlot.box, v.notesSlot.box, v.goalsSlot.box)
	for _, s := range v.sections {
		v.wallStack.Add(s.slot.box)
	}
	return v.wallStack
}

func (v *View) fillWall(notes []*caution.Node) {
	slots := []wallSlot{v.filterSlot, v.notesSlot, v.goalsSlot}
	content := [][]*caution.Node{nil, notes, nil}
	if f := v.filterRow(&v.wallFilt, false); f != nil {
		content[0] = []*caution.Node{f}
	}
	if len(v.goals.Children()) > 0 {
		content[2] = []*caution.Node{v.goals}
	}
	if b := v.goalBriefs(); b != nil {
		content[2] = append(content[2], b)
	}
	for _, s := range v.sections {
		slots = append(slots, s.slot)
		if s.shown {
			content = append(content, []*caution.Node{s.node})
		} else {
			content = append(content, nil)
		}
	}
	last := -1
	for i, c := range content {
		if len(c) > 0 {
			last = i
		}
	}
	for i, sl := range slots {
		kids := append([]*caution.Node(nil), content[i]...)
		if len(kids) > 0 && i < last {
			kids = append(kids, sl.gap)
		}
		setKids(sl.box, kids)
	}
}

func (v *View) display() []*Agent {
	var out []*Agent
	for _, a := range v.order {
		if t := v.tiles[a]; t != nil && (v.goal == "" || t.snap.Meta.Goal == v.goal) &&
			(t.snap.Meta.Goal == v.goal || !v.hub.GoalDone(t.snap.Meta.Goal)) &&
			(v.project == "" || projectOf(t.snap.Meta) == v.project) &&
			(v.hostOnly == "" || hostLabel(t.snap.Meta.Host) == v.hostOnly) &&
			(v.opOnly == "" || t.snap.Meta.Operator == v.opOnly) {
			out = append(out, a)
		}
	}
	return orderSessions(out, v.sessionKey, false)
}

var stateOrder = []string{"need", "work", "bg", "wait", "fail", "int", "done", "ended"}

type sessionKey struct {
	group, project string
	finished       time.Time
}

func (v *View) sessionKey(a *Agent) sessionKey {
	t := v.tiles[a]
	k := sessionKey{group: groupOf(t.state), project: projectOf(t.snap.Meta), finished: t.snap.Meta.Finished}
	if k.finished.IsZero() {
		k.finished = t.snap.lastActive()
	}
	return k
}

func railSection(group string) int {
	switch group {
	case "need":
		return 0
	case "done":
		return 2
	case "ended":
		return 3
	}
	return 1
}

func orderSessions(list []*Agent, key func(*Agent) sessionKey, byProject bool) []*Agent {
	keys := make(map[*Agent]sessionKey, len(list))
	for _, a := range list {
		keys[a] = key(a)
	}
	out := slices.Clone(list)
	slices.SortStableFunc(out, func(x, y *Agent) int {
		kx, ky := keys[x], keys[y]
		if c := cmp.Compare(slices.Index(stateOrder, kx.group), slices.Index(stateOrder, ky.group)); c != 0 || kx.group != "done" {
			return c
		}
		return ky.finished.Compare(kx.finished)
	})
	if !byProject {
		return out
	}
	type place struct {
		section int
		project string
	}
	at := func(a *Agent) place { return place{railSection(keys[a].group), keys[a].project} }
	rank := map[place]int{}
	for i, a := range out {
		if _, ok := rank[at(a)]; !ok {
			rank[at(a)] = i
		}
	}
	slices.SortStableFunc(out, func(x, y *Agent) int { return cmp.Compare(rank[at(x)], rank[at(y)]) })
	return out
}

func (v *View) layoutWall() {
	if v.goal != "" && !v.doneFilter && v.hub.GoalDone(v.goal) {
		v.goal = ""
	}
	if v.doneOpen() {
		v.drawDoneGoals()
	}
	disp := v.display()
	v.shown = disp
	v.uiCur = nil
	var tiles map[*Agent]*caution.Node
	var notes []*caution.Node
	if v.uiActive() {
		v.uiCur = v.uiNow()
		if v.uiSlot("tile") != nil {
			tiles = map[*Agent]*caution.Node{}
			first := ""
			for _, a := range disp {
				out, err := v.uiRenderSession("tile", v.uiCur, a)
				if err != nil {
					if first == "" {
						first = err.Error()
					}
					continue
				}
				tiles[a] = out
			}
			if first != "" {
				notes = append(notes, uiNotice(v.ui.name, "tile", first))
			}
		}
	}
	v.layoutGoals()
	waiting := 0
	for _, a := range disp {
		if groupOf(v.tiles[a].state) == "need" {
			waiting++
		}
	}
	bodies := make([][]*caution.Node, len(v.sections))
	for i, s := range v.sections {
		n := 0
		var kids []*caution.Node
		for _, a := range disp {
			t := v.tiles[a]
			if groupOf(t.state) != s.key {
				continue
			}
			n++
			switch {
			case s.inbox && n > 5:
			case s.inbox && waiting > 3 && t.row != nil:
				kids = append(kids, t.row)
			case s.inbox && t.card != nil:
				kids = append(kids, t.card)
			case tiles[a] != nil:
				kids = append(kids, tiles[a])
			case miniGroup(s.key):
				kids = append(kids, t.mini)
			default:
				kids = append(kids, t.node)
			}
		}
		if s.inbox && n > 5 {
			s.moreText.SetText(fmt.Sprintf("%d more waiting", n-5))
			kids = append(kids, s.more)
		}
		bodies[i] = kids
		s.shown = n > 0
		if s.shown {
			s.count.SetText(fmt.Sprint(n))
		}
	}
	for i, s := range v.sections {
		if len(bodies[i]) > 0 && s.node.Parent() == nil {
			v.wallPark.Add(s.node)
		}
		for _, k := range bodies[i] {
			if k.Parent() != s.body {
				s.body.Add(k)
			}
		}
	}
	for i, s := range v.sections {
		setKids(s.body, bodies[i])
	}
	if v.sel != nil && v.tiles[v.sel] == nil {
		v.sel = nil
	}
	v.markTarget()
	v.mountWall(v.uiCur, notes)
	v.layoutRail()
}

func (v *View) markTarget() {
	first := true
	for _, a := range v.shown {
		t := v.tiles[a]
		if t.card == nil && t.row == nil {
			continue
		}
		t.setTarget(v.sel == nil && first || v.sel == a)
		first = false
	}
}

func hints(hs [][2]string) *caution.Node {
	row := caution.HStack().Gap(12).Align("center")
	for _, h := range hs {
		row.Add(caution.HStack().Gap(5).Align("center").Kids(kbd(h[0]), caution.Label(h[1]).FontSize(11).Color("$inkFaint")))
	}
	return row
}

type goalRow struct {
	name   string
	states []State
	titles []string
	cost   spend
}

func (v *View) goalRows() (open, done []*goalRow) {
	byName := map[string]*goalRow{}
	var names []string
	for _, a := range v.order {
		t := v.tiles[a]
		if t == nil || t.snap.Meta.Goal == "" {
			continue
		}
		g := byName[t.snap.Meta.Goal]
		if g == nil {
			g = &goalRow{name: t.snap.Meta.Goal}
			byName[g.name] = g
			names = append(names, g.name)
		}
		g.states = append(g.states, t.state)
		g.titles = append(g.titles, clip(t.snap.Meta.Title, 18))
		g.cost.add(t.snap)
	}
	sort.Strings(names)
	for _, name := range names {
		if v.hub.GoalDone(name) {
			done = append(done, byName[name])
		} else {
			open = append(open, byName[name])
		}
	}
	return open, done
}

type goalChip struct {
	node, glass, row, count, hand, cost *caution.Node
	lead                                []*caution.Node
	tip, text, border, costText         string
	w                                   float64
}

func (c *goalChip) set(tip, count, cost, border string, w float64, need bool) {
	if c.tip != tip {
		c.glass.Tip(tip)
		c.tip = tip
	}
	if c.text != count {
		c.count.SetText(count)
		c.text = count
	}
	if c.border != border {
		c.node.Border(border, 1)
		c.border = border
	}
	if c.w != w {
		c.node.W(w)
		c.w = w
	}
	if c.costText != cost {
		c.cost.SetText(cost)
		c.costText = cost
	}
	kids := c.lead
	if cost != "" {
		kids = append(slices.Clip(kids), c.cost)
	}
	if need {
		kids = append(slices.Clip(kids), c.hand)
	}
	setKids(c.row, kids)
}

func (v *View) layoutGoals() {
	open, done := v.goalRows()
	was := v.goalChips
	v.goalChips = map[string]*goalChip{}
	var chips []*caution.Node
	var widths []float64
	add := func(key string, w float64, build func(c *goalChip) *caution.Node) *goalChip {
		c := was[key]
		if c == nil {
			c = &goalChip{glass: caution.Glass().HoverFill("$hover").Anchor(fill())}
			c.node = build(c)
		}
		v.goalChips[key] = c
		chips = append(chips, c.node)
		widths = append(widths, w)
		return c
	}
	for _, g := range open {
		name := g.name
		need := 0
		for _, st := range g.states {
			if st == NeedsYou {
				need++
			}
		}
		tip := name + "  ·  Show only this goal"
		border := "$edgeSoft"
		if v.goal == name {
			tip, border = name+"  ·  Showing only this goal  ·  Esc shows all", "$accent"
		}
		if need > 0 {
			tip += fmt.Sprintf("  ·  %d %s you", need, map[bool]string{true: "needs", false: "need"}[need == 1])
		}
		if note := v.hub.goalCapNote(name); note != "" {
			tip += "  ·  " + note
		}
		fin := v.recapFor(name) != nil
		if fin {
			tip = name + "  ·  Every session has finished  ·  Click for the recap"
		}
		tip += "  ·  Right-click for Goal done or Remove"
		title := clip(name, 28)
		count := fmt.Sprint(len(g.states))
		cost := ""
		if g.cost.known > 0 {
			cost = g.cost.String()
		}
		w := 12 + iconW(icTarget, 13) + 7 + drawnW(title, 13, gfx.FontOpts{Weight: 620}) + 7 + drawnW(count, 12, gfx.FontOpts{}) + 12
		if cost != "" {
			w += 7 + drawnW(cost, 12, gfx.FontOpts{Mono: true})
		}
		if need > 0 {
			w += 7 + iconW(icHand, 12)
		}
		key, lead, pick := "open|"+name, icon(icTarget, 13, "$accent"), func(*caution.Node) { v.filterGoal(name) }
		if fin {
			key, lead, pick = "fin|"+name, icon(icCheck, 13, "$stReady"), func(chip *caution.Node) { v.openRecap(name, chip) }
		}
		add(key, w, func(c *goalChip) *caution.Node {
			c.count = caution.Label("").FontSize(12).Color("$inkDim")
			c.cost = caution.Label("").FontSize(12).Mono().Color("$inkFaint")
			c.hand = icon(icHand, 12, "$stNeed")
			c.lead = []*caution.Node{lead, caution.Label(title).FontSize(13).Weight(620), c.count}
			c.row = caution.HStack().Gap(7).Align("center").Anchor(caution.A{Left: px(12), CenterY: px(0)}).Kids(c.lead...)
			return caution.Panel().H(30).Bg("$panel").Radius(15).Clips().Kids(
				c.glass.OnPick(func(_, _ float64, _ *caution.Node) { pick(c.node) }),
				c.row,
			).Context(
				caution.ContextItem{Title: "Goal done", OnPick: func() { v.markGoalDone(name) }},
				caution.ContextItem{Title: "Remove", OnPick: func() { v.confirmRemoveGoal(name) }},
			)
		}).set(tip, count, cost, border, w, need > 0)
	}
	if v.doneFilter && v.hub.GoalDone(v.goal) {
		name := v.goal
		title := clip(name, 28)
		w := 12 + iconW(icCheck, 13) + 7 + drawnW(title, 13, gfx.FontOpts{Weight: 600}) + 12
		add("filter|"+name, w, func(c *goalChip) *caution.Node {
			return caution.Panel().H(30).Radius(15).Border("$accent", 1).W(w).Clips().Kids(
				c.glass.Tip(name+"  ·  Showing this done goal's sessions  ·  Esc shows all").OnPick(func(_, _ float64, _ *caution.Node) { v.filterGoal(name) }),
				caution.HStack().Gap(7).Align("center").Anchor(caution.A{Left: px(12), CenterY: px(0)}).Kids(
					icon(icCheck, 13, "$inkFaint"),
					caution.Label(title).FontSize(13).Weight(600).Color("$inkDim"),
				),
			).Context(
				caution.ContextItem{Title: "Reopen", OnPick: func() { go v.hub.SetGoalDone(name, false, true) }},
				caution.ContextItem{Title: "Remove", OnPick: func() { v.confirmRemoveGoal(name) }},
			)
		})
	}
	if len(done) > 0 {
		label := fmt.Sprintf("%d done goals", len(done))
		if len(done) == 1 {
			label = "1 done goal"
		}
		w := 12 + iconW(icCheck, 13) + 7 + drawnW(label, 12, gfx.FontOpts{Weight: 600}) + 12
		add("done|"+label, w, func(c *goalChip) *caution.Node {
			return caution.Panel().H(30).Radius(15).Border("$edgeSoft", 1).W(w).Clips().Kids(
				c.glass.Tip("Show the done goals").OnPick(func(_, _ float64, _ *caution.Node) { v.openDoneGoals() }),
				caution.HStack().Gap(7).Align("center").Anchor(caution.A{Left: px(12), CenterY: px(0)}).Kids(
					icon(icCheck, 13, "$inkDim"),
					caution.Label(label).FontSize(12).Weight(600).Color("$inkDim"),
				),
			)
		})
	}
	if n := len(v.hub.Archived()); n > 0 {
		label := fmt.Sprintf("%d archived", n)
		w := 12 + iconW(icArchive, 13) + 7 + drawnW(label, 12, gfx.FontOpts{Weight: 600}) + 12
		add("archived|"+label, w, func(c *goalChip) *caution.Node {
			return caution.Panel().H(30).Radius(15).Border("$edgeSoft", 1).W(w).Clips().Kids(
				c.glass.Tip("Show the archived sessions").OnPick(func(_, _ float64, _ *caution.Node) { v.openArchived() }),
				caution.HStack().Gap(7).Align("center").Anchor(caution.A{Left: px(12), CenterY: px(0)}).Kids(
					icon(icArchive, 13, "$inkDim"),
					caution.Label(label).FontSize(12).Weight(600).Color("$inkDim"),
				),
			)
		})
	}
	v.syncEmptyArchived()
	rows := wrapChips(widths, v.goalsWidth(), 8)
	for len(v.goalLines) < len(rows) {
		v.goalLines = append(v.goalLines, caution.HStack().Gap(8).Align("center"))
	}
	for i, r := range rows {
		setKids(v.goalLines[i], chips[r[0]:r[1]])
	}
	setKids(v.goals, v.goalLines[:len(rows)])
}

func (v *View) goalsWidth() float64 {
	w := 1440.0
	if v.s != nil {
		w, _ = v.s.Viewport()
	}
	return w - 2*wallPad
}

func wrapChips(widths []float64, avail, gap float64) [][2]int {
	var rows [][2]int
	start, used := 0, 0.0
	for i, w := range widths {
		if i > start && used+gap+w > avail {
			rows = append(rows, [2]int{start, i})
			start, used = i, 0
		}
		if i > start {
			used += gap
		}
		used += w
	}
	if start < len(widths) {
		rows = append(rows, [2]int{start, len(widths)})
	}
	return rows
}

func (v *View) markGoalDone(name string) { v.confirmGoalDone(name, false) }

func (v *View) confirmGoalDone(name string, ask bool) {
	var live, reflecting []string
	for _, a := range v.hub.goalSessions(name) {
		switch s := a.Snapshot(); s.State {
		case Working, Starting, NeedsYou, Waiting, Background:
			live = append(live, s.Meta.Title)
		}
		if a.reflectsOnEnd() {
			reflecting = append(reflecting, a.Snapshot().Meta.Title)
		}
	}
	finish := func() {
		if v.goal == name {
			v.goal = ""
		}
		go v.hub.SetGoalDone(name, true, true)
	}
	if len(live) == 0 && len(reflecting) == 0 && !ask {
		finish()
		return
	}
	text := "Its sessions stay as they are, and the goal can be reopened."
	if len(live) == 0 && len(reflecting) > 0 {
		text = "The goal can be reopened."
	}
	if len(live) > 0 {
		text = fmt.Sprintf("This stops %s, which %s not finished. Their conversations stay, and the goal can be reopened.", strings.Join(live, ", "), map[bool]string{true: "has", false: "have"}[len(live) == 1])
	}
	if note := reflectNote(reflecting); note != "" {
		text += " " + note
	}
	v.showDialog(caution.Dialog("Mark "+name+" done?").CardSize(460, 190).Kids(
		caution.Label(text).
			FontSize(13).Color("$inkDim").Wrap().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16)}),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(20)}).Kids(
			caution.Button("Cancel").OnClick(v.closeDialog),
			caution.Button("Mark done").Primary().OnClick(func() { v.closeDialog(); finish() }),
		),
	))
}

func (v *View) confirmRemoveGoal(name string) {
	var titles, reflecting []string
	for _, a := range v.hub.goalSessions(name) {
		titles = append(titles, a.Snapshot().Meta.Title)
		if a.reflectsInBulk() {
			reflecting = append(reflecting, a.Snapshot().Meta.Title)
		}
	}
	remove := func(keepWork bool) func() {
		return func() {
			v.closeDialog()
			if v.goal == name {
				v.goal = ""
			}
			go v.hub.RemoveGoal(name, keepWork, true)
		}
	}
	text := fmt.Sprintf("This stops and removes %s. Their conversations stay on disk. A worktree goes too when all its work is merged or pushed.", strings.Join(titles, ", "))
	if note := reflectNote(reflecting); note != "" {
		text += " " + note
	}
	buttons := []*caution.Node{
		caution.Button("Cancel").OnClick(v.closeDialog),
		caution.Button("Remove goal").Primary().OnClick(remove(true)),
	}
	if left := v.hub.goalLeftovers(name); len(left) > 0 {
		text += " " + strings.Join(left, ". ") + ". Keep worktrees leaves those worktrees and branches in place. Delete worktrees throws that work away."
		buttons = []*caution.Node{
			caution.Button("Cancel").OnClick(v.closeDialog),
			caution.Button("Delete worktrees").OnClick(remove(false)),
			caution.Button("Keep worktrees").Primary().OnClick(remove(true)),
		}
	}
	v.showDialog(caution.Dialog("Remove "+name+"?").CardSize(520, 240).Kids(
		caution.Label(text).FontSize(13).Color("$inkDim").Wrap().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16)}),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(20)}).Kids(buttons...),
	))
}

func (v *View) goalsChanged() {
	v.s.Update(func() {
		if v.goal != "" && len(v.hub.goalSessions(v.goal)) == 0 {
			v.goal = ""
		}
		v.layoutWall()
		v.refreshSummary()
	})
}

func (v *View) select_(a *Agent) {
	if v.sel != nil && v.tiles[v.sel] != nil {
		v.tiles[v.sel].setSelected(false)
	}
	v.sel = a
	if t := v.tiles[a]; t != nil {
		t.setSelected(true)
		if v.uiActive() {
			v.refreshUI()
		}
		switch {
		case t.state == NeedsYou && t.card != nil:
			t.card.Reveal()
		case miniGroup(groupOf(t.state)):
			t.mini.Reveal()
		default:
			t.node.Reveal()
		}
	}
	v.markTarget()
}

func (v *View) move(d int) {
	if v.focus != nil || len(v.shown) == 0 {
		return
	}
	i := -1
	for j, a := range v.shown {
		if a == v.sel {
			i = j
		}
	}
	switch {
	case i < 0 && d > 0:
		i = 0
	case i < 0:
		i = len(v.shown) - 1
	default:
		i = (i + d + len(v.shown)) % len(v.shown)
	}
	v.select_(v.shown[i])
}

func (v *View) target() *Agent {
	if v.focus != nil {
		return v.focus.a
	}
	if v.sel != nil {
		return v.sel
	}
	for _, a := range v.shown {
		if v.tiles[a].state == NeedsYou {
			return a
		}
	}
	return nil
}

func (v *View) interruptTarget() {
	if a := v.target(); a != nil {
		a.Interrupt()
	}
}

func (v *View) answer(allow, always bool) {
	a := v.target()
	if a == nil {
		return
	}
	s := a.Snapshot()
	if len(s.Pending) == 0 || len(s.Pending[0].Questions) > 0 || s.Pending[0].Tool == "ExitPlanMode" {
		return
	}
	if allow && v.commandHidden(a) {
		return
	}
	a.Answer(s.Pending[0].ReqID, allow, always && s.Pending[0].CanAlways, nil)
}

func (v *View) commandHidden(a *Agent) bool {
	if v.focus != nil && v.focus.a == a {
		return v.focus.cmdCut
	}
	t := v.tiles[a]
	return t != nil && t.cmdHidden()
}

func (v *View) nextWaiting() {
	var waiting []*Agent
	for _, a := range v.shown {
		if v.tiles[a].state == NeedsYou {
			waiting = append(waiting, a)
		}
	}
	if len(waiting) == 0 {
		return
	}
	next := waiting[0]
	for i, a := range waiting {
		if a == v.sel && i+1 < len(waiting) {
			next = waiting[i+1]
		}
	}
	v.closeFocus()
	v.select_(next)
}

func (v *View) bindKeys() {
	s := v.s
	on := func(combo string, fn func()) {
		reserveKey(combo)
		s.OnKey(combo, func() {
			if v.tour == nil && !v.termOpen() && !v.browserOpen() {
				fn()
			}
		})
	}
	for i := 1; i <= 9; i++ {
		n := i
		on(fmt.Sprintf("%s+%d", platform.ModKey, n), func() {
			if v.settings != nil {
				v.settings.pick(n - 1)
			}
		})
	}
	on(platform.ModKey+"+0", v.closeFocus)
	on(platform.ModKey+"+n", v.openNew)
	on(platform.ModKey+"+t", v.openTerm)
	on(platform.ModKey+"+k", v.openPalette)
	on(platform.ModKey+"+f", func() {
		if v.focus != nil && v.focus.subv == nil {
			v.focus.find.open()
		}
	})
	on(platform.ModKey+"+g", func() {
		if v.focus != nil && v.focus.find.on {
			v.focus.find.step(1)
		}
	})
	on(platform.ModKey+"+shift+g", func() {
		if v.focus != nil && v.focus.find.on {
			v.focus.find.step(-1)
		}
	})
	on(platform.ModKey+"+l", v.focusInput)
	on(platform.ModKey+"+d", func() {
		if v.focus != nil {
			v.switchTo(v.hub.Dispatcher)
		}
		v.focusCommand()
	})
	on(platform.ModKey+"+j", v.nextWaiting)
	on(platform.ModKey+"+.", v.interruptTarget)
	on(platform.ModKey+"+e", func() {
		if a := v.target(); a != nil && len(a.Snapshot().Queued) > 0 {
			v.openFocus(a)
			v.focus.editNewest()
		}
	})
	on(platform.ModKey+"+shift+e", func() {
		switch {
		case v.focus != nil:
			v.focus.sendNow()
		case v.target() != nil:
			go v.target().SendNow("")
		}
	})
	on(platform.ModKey+"+backspace", func() {
		if a := v.target(); a != nil {
			v.confirmRemove(a)
		}
	})
	for _, k := range []string{"j", "down"} {
		on(k, func() { v.step(1) })
	}
	for _, k := range []string{"k", "up"} {
		on(k, func() { v.step(-1) })
	}
	for _, k := range []string{"enter", "o"} {
		on(k, func() {
			switch {
			case v.askSend != nil:
				v.askSend()
			case v.focus != nil && v.focus.subv != nil:
			case v.focus != nil:
				v.focus.composer.Focus()
			case v.sel != nil:
				v.openFocus(v.sel)
			}
		})
	}
	on("a", func() { v.answer(true, false) })
	on("shift+a", func() { v.answer(true, true) })
	on("d", func() { v.answer(false, false) })
	on(platform.ModKey+"+y", func() { v.answer(true, false) })
	on(platform.ModKey+"+shift+y", func() { v.answer(true, true) })
	on(platform.ModKey+"+shift+d", func() { v.answer(false, false) })
	on(".", v.interruptTarget)
	on("r", func() {
		if a := v.target(); a != nil {
			v.openRename(a)
		}
	})
	on("c", v.toggleChanges)
	on("n", func() { v.nextNote(1) })
	on("shift+n", func() { v.nextNote(-1) })
	on(platform.ModKey+"+shift+c", v.toggleChanges)
	on("/", v.openPalette)
	on("shift+/", v.openShortcuts)
	on("?", v.openShortcuts)
	on("shift+?", v.openShortcuts)
	reserveKey("escape")
	s.OnKey("escape", func() {
		switch {
		case v.tour != nil:
			v.tour.end()
		case v.termOpen():
			v.focus.term.close()
		case v.browserOpen():
			v.focus.web.close()
		case v.focus != nil && v.focus.subv != nil:
			v.focus.subv.back()
		case v.focus != nil && v.focus.editing != 0:
			v.focus.cancelEdit()
		case v.focus != nil && v.focus.find.on:
			v.focus.find.close()
		case v.focus != nil && v.focus.chg.isOpen():
			v.focus.chg.close()
		case v.focus != nil:
			v.closeFocus()
		case v.doneOpen():
			v.closeDoneGoals()
		case v.archivedOpen():
			v.closeArchived()
		case v.recapPop != nil:
			v.closeRecap()
		case v.goal != "":
			v.filterGoal(v.goal)
		case v.project != "":
			v.filterProject(v.project)
		case v.opOnly != "":
			v.filterOperator(v.opOnly)
		case v.sel != nil:
			v.tiles[v.sel].setSelected(false)
			v.sel = nil
		}
	})
}

type paletteItem struct {
	label, hint, glyph string
	run                func()
	group              string
}

func (v *View) filterGoal(name string) {
	v.doneFilter = false
	if v.goal == name {
		v.goal = ""
	} else {
		v.goal = name
	}
	v.layoutWall()
}

func (v *View) confirmEnd(a *Agent) {
	if a == v.hub.Dispatcher {
		return
	}
	title := a.Snapshot().Meta.Title
	text := "This stops its process. Its conversation stays, and the next message picks it up again."
	if a.reflecting() {
		text = "It is writing what it learned to memory. Ending it now skips that and stops its process."
	} else if a.reflectsOnEnd() {
		text = "It first takes up to 2 minutes to write what it learned to memory, then stops. Ending it again skips that. Its conversation stays."
	}
	v.showDialog(caution.Dialog("End "+title+"?").CardSize(440, 170).Kids(
		caution.Label(text).
			FontSize(13).Color("$inkDim").Wrap().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16)}),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(20)}).Kids(
			caution.Button("Cancel").OnClick(v.closeDialog),
			caution.Button("End session").Primary().OnClick(func() { v.closeDialog(); a.Stop() }),
		),
	))
}

func (v *View) confirmResume(list []*Agent) {
	head := "Switchboard quit while this session was in the middle of a turn or had background work running:"
	if len(list) > 1 {
		head = fmt.Sprintf("Switchboard quit while these %d sessions were in the middle of a turn or had background work running:", len(list))
	}
	v.resumeDialog(list, head, "Resume tells each one Switchboard restarted and to carry on where it left off.", func() { v.hub.Resume(list) })
}

func (v *View) confirmReconnect(on string, list []*Agent) {
	head := fmt.Sprintf("The connection to %s dropped while this session was working:", on)
	if len(list) > 1 {
		head = fmt.Sprintf("The connection to %s dropped while these %d sessions were working:", on, len(list))
	}
	v.resumeDialog(list, head, "Resume tells each one its turn stopped and to carry on where it left off.", func() { v.hub.ResumeDropped(list) })
}

func (v *View) resumeDialog(list []*Agent, head, what string, resume func()) {
	var names []string
	for _, a := range list {
		names = append(names, "• "+a.Snapshot().Meta.Title)
	}
	if len(names) > 8 {
		names = append(names[:7], fmt.Sprintf("• and %d more", len(list)-7))
	}
	v.showDialog(caution.Dialog("Resume interrupted sessions?").CardSize(460, 170+18*float64(len(names))).Kids(
		caution.VStack().Gap(8).Align("stretch").Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16)}).Kids(
			caution.Label(head).FontSize(13).Color("$inkDim").Wrap(),
			caution.Label(strings.Join(names, "\n")).FontSize(13).Wrap(),
			caution.Label(what).FontSize(13).Color("$inkDim").Wrap(),
		),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(20)}).Kids(
			caution.Button("Not now").OnClick(v.closeDialog),
			caution.Button("Resume all").Primary().OnClick(func() { v.closeDialog(); resume() }),
		),
	))
}

func (v *View) paletteItems() []paletteItem {
	items := []paletteItem{
		{"New session", platform.ModLabel + "N", icPlus, v.openNew, "Actions"},
		{"Ask the dispatcher", "", icSparkles, v.focusCommand, "Actions"},
		{"Write a message", platform.ModLabel + "L", icSend, v.focusInput, "Actions"},
		{"Next session that needs you", platform.ModLabel + "J", icHand, v.nextWaiting, "Actions"},
		{"All sessions", platform.ModLabel + "0", icLayers, v.closeFocus, "Actions"},
		{"Show done goals", "", icCheck, v.openDoneGoals, "Actions"},
		{"Archived sessions", "", icArchive, v.openArchived, "Actions"},
		{"Keyboard shortcuts", "?", icKeys, v.openShortcuts, "Actions"},
		{"Show the tour", "", icSparkles, v.startTour, "Actions"},
		{"Settings", platform.ModLabel + ",", icSettings, v.openSettings, "Actions"},
		{"Check for updates", "", icRetry, v.checkForUpdates, "Actions"},
		{"Report a problem", "", icAlert, v.reportProblem, "Actions"},
	}
	if tag := v.hub.UpdateReady(); tag != "" {
		items = append(items, paletteItem{"Restart to update to " + strings.TrimPrefix(tag, "v"), "", icSettings, v.restartToUpdate, "Actions"})
	}
	if a := v.target(); a != nil && v.hub.isArchived(a) {
		g := "On " + a.Snapshot().Meta.Title
		items = append(items,
			paletteItem{"Restore to the wall", "", icArchive, func() { go v.hub.Restore(a) }, g},
			paletteItem{"Remove", "", icCircle, func() { v.confirmRemove(a) }, g},
		)
	} else if a != nil {
		title := a.Snapshot().Meta.Title
		g := "On " + title
		items = append(items,
			paletteItem{"Allow what it asks", "A  " + platform.ModLabel + "Y", icCheck, func() { v.answer(true, false) }, g},
			paletteItem{"Deny what it asks", "D  " + platform.ShiftLabel + platform.ModLabel + "D", icFail, func() { v.answer(false, false) }, g},
			paletteItem{"Interrupt the turn", platform.ModLabel + ".", icPause, a.Interrupt, g},
			paletteItem{"Rename", "R", icCircle, func() { v.openRename(a) }, g},
		)
		if a != v.hub.Dispatcher {
			items = append(items,
				paletteItem{"End the session", "", icCircle, func() { v.confirmEnd(a) }, g},
				paletteItem{"Archive the session", "", icArchive, func() { v.archiveSession(a) }, g},
				paletteItem{"Remove from the wall", platform.ModLabel + platform.BackspaceLabel, icCircle, func() { v.confirmRemove(a) }, g},
			)
		}
		items = append(items, v.hostItems(a, g)...)
	}
	items = append(items, v.hostActions()...)
	items = append(items, v.operatorPaletteItems()...)
	items = append(items, v.scriptPaletteItems()...)
	for _, a := range v.shown {
		items = append(items, v.sessionItem(a, a.Snapshot()))
	}
	open, done := v.goalRows()
	for _, g := range open {
		name := g.name
		items = append(items, paletteItem{"Mark " + name + " done", "", icCheck, func() { v.markGoalDone(name) }, "Goals"})
	}
	for _, g := range done {
		name := g.name
		items = append(items, paletteItem{"Reopen " + name, "", icTarget, func() { go v.hub.SetGoalDone(name, false, true) }, "Goals"})
	}
	for _, g := range append(open, done...) {
		name := g.name
		items = append(items, paletteItem{"Remove " + name, "", icCircle, func() { v.confirmRemoveGoal(name) }, "Goals"})
	}
	if v.project != "" {
		items = append(items, paletteItem{"All projects", "", icFolder, func() { v.filterProject(v.project) }, "Projects"})
	}
	if v.hostOnly != "" {
		items = append(items, paletteItem{"All hosts", "", icFolder, func() { v.filterHost("") }, "Hosts"})
	}
	if names := v.wallHosts(); len(names) > 1 {
		for _, name := range names {
			name := name
			items = append(items, paletteItem{"Show only sessions on " + name, "", icFolder, func() { v.filterHost(name) }, "Hosts"})
		}
	}
	if names := v.projects(); len(names) > 1 {
		for _, name := range names {
			name := name
			items = append(items, paletteItem{"Show only " + name, "", icFolder, func() { v.filterProject(name) }, "Projects"})
		}
	}
	cur, _ := v.hub.ActiveUI()
	if cur != "" {
		items = append(items, paletteItem{"Use default interface", "", icLayers, func() { v.useUI("") }, "Interface"})
	}
	for _, name := range v.uiNames() {
		name := name
		if name != cur {
			items = append(items, paletteItem{"Use " + name + " interface", "", icLayers, func() { v.useUI(name) }, "Interface"})
		}
	}
	for _, name := range themeNames(v.set) {
		name := name
		items = append(items, paletteItem{name + " theme", "", icSettings, func() {
			go v.hub.UpdateSettings(func(s *Settings) { s.Theme = name })
		}, "Theme"})
	}
	return items
}

func (v *View) sessionItem(a *Agent, s Snapshot) paletteItem {
	return paletteItem{s.Meta.Title + "  ·  " + providerName(s.Meta.Provider) + "  ·  " + s.State.String(),
		"", stateIcon(s.State), func() { v.select_(a); v.openFocus(a) }, "Sessions"}
}

func (v *View) openPalette() {
	all := v.paletteItems()
	live := make([]paletteItem, len(v.shown))
	liveSnaps := make([]Snapshot, len(v.shown))
	for i, a := range v.shown {
		liveSnaps[i] = a.Snapshot()
		live[i] = v.sessionItem(a, liveSnaps[i])
	}
	field := caution.TextField("").Placeholder("Type a command or a session, or a message for the dispatcher")
	list := caution.VStack().Gap(2).Align("stretch").NoFade().Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)})
	var matches []paletteItem
	var rows []*caution.Node
	hi := 0
	run := func(it paletteItem) {
		v.closeDialog()
		it.run()
	}
	var render func()
	render = func() {
		list.Clear()
		rows = rows[:0]
		group := ""
		for i, it := range matches {
			it := it
			if it.group != group {
				group = it.group
				list.Add(caution.Panel().H(28).Kids(caution.Label(strings.ToUpper(group)).FontSize(11).Weight(650).Color("$inkFaint").
					Anchor(caution.A{Left: px(12), Bottom: px(4)})))
			}
			bg := "$panel"
			if i == hi {
				bg = "$control"
			}
			row := caution.Panel().H(36).Radius(6).Bg(bg).NoFade().Kids(
				caution.Glass().HoverFill("$hover").Anchor(fill()).OnPick(func(_, _ float64, _ *caution.Node) { run(it) }),
				caution.HStack().Gap(10).Align("center").Anchor(caution.A{Left: px(12), Right: px(12), Top: px(0), Bottom: px(0)}).Kids(
					icon(it.glyph, 14, "$inkDim"),
					caution.Label(clip(it.label, 70)).FontSize(13).Fill(1),
				),
			)
			if it.hint != "" {
				row.Add(kbd(it.hint).Anchor(caution.A{Right: px(12), CenterY: px(0)}))
			}
			list.Add(row)
			rows = append(rows, row)
		}
		if len(matches) == 0 {
			list.Add(caution.Label("Enter sends this to the dispatcher").FontSize(13).Color("$inkFaint").Pad(10))
		}
	}
	archList := v.hub.Archived()
	archived := newestArchived(archList)
	byID := map[string]*Agent{}
	for _, a := range archList {
		byID[a.Snapshot().Meta.ID] = a
	}
	filter := func(q string) {
		words := searchWords(q)
		q = strings.ToLower(strings.TrimSpace(q))
		matches = matches[:0]
		shown := map[string]bool{}
		end := -1
		for _, it := range all {
			if q == "" || fuzzy(strings.ToLower(it.label), q) {
				matches = append(matches, it)
				if it.group == "Sessions" {
					shown[it.label] = true
					end = len(matches)
				}
			}
		}
		var found []paletteItem
		for i, s := range liveSnaps {
			if ok, _ := searchSession(s, words); ok && len(words) > 0 && !shown[live[i].label] {
				found = append(found, live[i])
			}
		}
		if end < 0 {
			end = len(matches)
		}
		matches = slices.Insert(matches, end, found...)
		for _, s := range archived {
			if ok, _ := searchSession(s, words); ok && len(words) > 0 {
				a := byID[s.Meta.ID]
				matches = append(matches, paletteItem{s.Meta.Title + "  ·  Archived " + agoLabel(s.Meta.Archived, time.Now()),
					"", icArchive, func() { v.openArchivedSession(a) }, "Archived"})
			}
		}
		hi = 0
		render()
	}
	field.OnInput(filter)
	field.OnNav(func(d int) {
		if len(matches) > 0 {
			rows[hi].Bg("$panel")
			hi = (hi + d + len(matches)) % len(matches)
			rows[hi].Bg("$control").Reveal()
		}
	})
	field.OnSubmit(func(q string) {
		if len(matches) > 0 {
			run(matches[hi])
			return
		}
		if strings.TrimSpace(q) != "" {
			msg := v.routeOperator(q)
			v.closeDialog()
			go v.hub.Dispatcher.Send(msg)
		}
	})
	filter("")
	d := caution.Dialog("").CardSize(620, 460).Kids(
		caution.HStack().Gap(10).Align("center").Anchor(caution.A{Left: px(16), Right: px(16), Top: px(14)}).Kids(
			icon(icSearch, 16, "$inkFaint"), field.Fill(1)),
		caution.Panel().H(1).Bg("$edgeSoft").Anchor(caution.A{Left: px(0), Right: px(0), Top: px(60)}),
		caution.Scroll().Anchor(caution.A{Left: px(8), Right: px(8), Top: px(68), Bottom: px(8)}).Kids(list),
	)
	v.showDialog(d)
	field.Focus()
}

func fuzzy(s, q string) bool {
	i := 0
	for _, r := range s {
		if i < len(q) && byte(r) == q[i] {
			i++
		}
	}
	return i == len(q)
}

type removeFacts struct {
	top       string
	left      string
	leftErr   error
	unfetched string
	heir      string
}

func (v *View) gatherRemoveFacts(a *Agent, m Meta) removeFacts {
	var f removeFacts
	if h := v.hub.worktreeHeir(a, m); h != nil {
		f.heir = h.Snapshot().Meta.Title
	} else if m.Worktree != "" {
		f.left, f.leftErr = worktreeLeftovers(m)
		f.top = worktreeTop(m)
	}
	f.unfetched = v.hub.unfetched(m)
	return f
}

func (v *View) confirmRemove(a *Agent) {
	if a == v.hub.Dispatcher {
		return
	}
	m := a.Snapshot().Meta
	if m.Host == "" {
		v.showRemove(a, m, v.gatherRemoveFacts(a, m))
		return
	}
	v.showDialog(caution.Dialog("Remove "+m.Title+"?").CardSize(480, 150).Kids(
		caution.Label("Checking its work on "+m.Host+"…").FontSize(13).Color("$inkDim").Anchor(caution.A{Left: px(20), Top: px(16)}),
		caution.Button("Cancel").Anchor(caution.A{Right: px(20), Bottom: px(20)}).OnClick(v.closeDialog)))
	d := v.dialog
	go func() {
		f := v.gatherRemoveFacts(a, m)
		v.s.Update(func() {
			if v.dialog == d {
				v.showRemove(a, m, f)
			}
		})
	}()
}

func (v *View) showRemove(a *Agent, m Meta, f removeFacts) {
	text := "This ends its process and takes it off the wall. Its conversation stays on disk."
	if a.reflectsOnEnd() {
		text = "It first takes up to 2 minutes to write what it learned to memory, then ends and leaves the wall. Its conversation stays on disk."
	}
	buttons := []*caution.Node{
		caution.Button("Cancel").OnClick(v.closeDialog),
		caution.Button("Remove").Primary().OnClick(func() { v.closeDialog(); go v.hub.Remove(a, m.Worktree != "") }),
	}
	if m.Worktree != "" {
		left, err := f.left, f.leftErr
		switch {
		case f.heir != "":
			text += " Its worktree stays for " + f.heir + ", which works in it."
		case err == nil && left == "":
			text += " Its worktree and branch " + m.WorkBranch + " go too, since all their work is merged or pushed."
		default:
			if left == "" {
				left = "changes Switchboard could not check"
			}
			text = "Its worktree has " + left + ". Keep worktree leaves it at " + shortPathOn(m.Host, f.top) +
				" on branch " + m.WorkBranch + ". Delete worktree throws that work away."
			buttons = []*caution.Node{
				caution.Button("Cancel").OnClick(v.closeDialog),
				caution.Button("Delete worktree").OnClick(func() { v.closeDialog(); go v.hub.Remove(a, true) }),
				caution.Button("Keep worktree").Primary().OnClick(func() { v.closeDialog(); go v.hub.Remove(a, false) }),
			}
		}
	}
	if u := f.unfetched; u != "" {
		text += " Its " + u + "."
	}
	if m.Host != "" && hostState(m.Host) != host.Connected {
		text += " " + m.Host + " is unreachable, so its checkpoints, and its worktree if you remove it, are cleaned up when the host is back."
	}
	d := caution.Dialog("Remove "+m.Title+"?").CardSize(480, 210).Kids(
		caution.Label(text).FontSize(13).Color("$inkDim").Wrap().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16)}),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(20)}).Kids(buttons...),
	)
	v.showDialog(d)
}

const (
	emptyW     = 480.0
	emptyPad   = 24.0
	emptyIconH = 56.0
	emptyLead  = "Start one yourself, or give the dispatcher a goal and it starts the sessions for you."
)

func (v *View) fillEmptyAgents() {
	agents := v.emptyAgents
	agents.Clear()
	v.emptyCards = nil
	on, installed, goos, known, fail := v.hub.dispatcherAgents()
	for _, p := range providers {
		title := providerName(p)
		if on != "" {
			title += " on " + on
		}
		head := caution.HStack().Gap(10).Align("center").Kids(
			icon(agentIcon(p), 14, "$inkDim"),
			caution.Label(title).FontSize(13).Weight(560).Fill(1),
		)
		body := caution.VStack().Gap(8).Pad(10).Align("stretch").Anchor(caution.A{Left: px(0), Right: px(0)}).Kids(head)
		card := caution.Panel().H(36).Bg("$panel").Radius(8).Border("$edgeSoft", 1).Kids(body)
		if !known {
			head.Add(caution.Label("Unknown until " + on + " connects").FontSize(12).Color("$inkFaint"))
		} else if slices.Contains(installed, p) {
			head.Add(icon(icCheck, 13, "$stReady"))
			head.Add(caution.Label("Installed").FontSize(12).Color("$stReady"))
		} else if fail != "" && len(installed) == 0 {
			head.Add(caution.Label("Could not check " + on).FontSize(12).Color("$stFail"))
		} else {
			cmd, name := installCommand(p, goos), providerName(p)
			head.Add(icon(icCircle, 13, "$inkFaint"))
			head.Add(caution.Label("Not installed").FontSize(12).Color("$inkFaint"))
			body.Add(caution.HStack().Gap(10).Align("center").Kids(
				caution.Label(cmd).FontSize(12).Mono().Color("$ink").Wrap().Selectable().Fill(1),
				iconButton(icCopy, "Copy the install command", func() {
					v.s.WriteClipboard(cmd)
					v.toast("Copied the " + name + " install command.")
				}),
			))
			card.H(84)
		}
		v.emptyCards = append(v.emptyCards, [2]*caution.Node{card, body})
		agents.Add(card)
	}
	v.fitEmpty()
}

func (v *View) buildEmpty() *caution.Node {
	v.emptyAgents = caution.VStack().Gap(6).Align("stretch").W(emptyW)
	agents := v.emptyAgents
	v.fillEmptyAgents()
	examples := caution.VStack().Gap(6).Align("stretch").W(emptyW)
	for _, ex := range []string{
		"Start a Claude session in ~/code/app to fix the failing tests",
		"Split the settings page redesign across three Codex sessions",
		"Ask Gemini to write docs for the new billing API",
	} {
		ex := ex
		examples.Add(caution.Panel().H(40).Bg("$panel").Radius(8).Border("$edgeSoft", 1).Kids(
			caution.Glass().HoverFill("$hover").Anchor(fill()).OnPick(func(_, _ float64, _ *caution.Node) { v.cmd.SetValueNow(ex); v.keepBarDraft(); v.cmd.Focus() }),
			caution.HStack().Gap(10).Align("center").Anchor(caution.A{Left: px(14), Right: px(14), CenterY: px(0)}).Kids(
				icon(icSparkles, 14, "$accent"),
				caution.Label(ex).FontSize(13).Color("$inkDim").Wrap().Fill(1),
			)))
	}
	v.emptyArch, v.emptyArchLabel = caution.HStack().Gap(8).Align("center"), "\x00"
	v.syncEmptyArchived()
	lead := caution.Label(emptyLead).FontSize(13).Color("$inkDim").Wrap()
	v.emptyWide = []*caution.Node{agents, examples, lead}
	v.emptyIcon, v.emptyIconOn = icon(icLayers, 40, "$inkFaint"), true
	v.emptyTop = caution.Panel().H(0)
	v.emptyBody = caution.VStack().Gap(16).Align("center").Kids(
		v.emptyIcon,
		caution.VStack().Gap(6).Align("center").Kids(
			caution.Label("No sessions yet").FontSize(20).Weight(650),
			lead,
		),
		caution.HStack().Gap(8).Align("center").Kids(
			caution.Button("New session").Primary().OnClick(v.openNew), kbd(platform.ModLabel+"N"), shortcutsHint(v.openShortcuts),
		),
		v.emptyArch,
		caution.Label("AGENTS").FontSize(11).Weight(650).Color("$inkFaint"),
		agents,
		caution.Label("TRY THE DISPATCHER").FontSize(11).Weight(650).Color("$inkFaint"),
		examples,
	)
	return caution.Scroll().Anchor(fill()).Kids(
		caution.VStack().Pad(emptyPad).Align("center").Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)}).Kids(v.emptyTop, v.emptyBody))
}

func (v *View) fitEmpty() { v.fitEmptyTry(20) }

func (v *View) fitEmptyTry(tries int) {
	if v.emptyBody == nil || v.emptyGo.Parent() == nil {
		return
	}
	v.emptyGo.Bounds(func(_, _, w, h float64) {
		if w <= 0 || h <= 0 {
			if later := v.later(); later != nil && tries > 0 {
				later(50*time.Millisecond, func() { v.fitEmptyTry(tries - 1) })
			}
			return
		}
		col := max(0, min(emptyW, w-2*emptyPad))
		v.emptyWide[0].W(col)
		v.emptyWide[1].W(col)
		v.emptyWide[2].W(max(0, min(math.Ceil(drawnW(emptyLead, 13, gfx.FontOpts{}))+2, w-2*emptyPad)))
		left := len(v.emptyCards)
		for _, c := range v.emptyCards {
			card := c[0]
			c[1].Bounds(func(_, _, _, ch float64) {
				card.H(ch)
				if left--; left == 0 {
					v.centerEmpty(h)
				}
			})
		}
		if left == 0 {
			v.centerEmpty(h)
		}
	})
}

func (v *View) centerEmpty(h float64) {
	v.emptyBody.Bounds(func(_, _, _, bh float64) {
		if !v.emptyIconOn {
			bh += emptyIconH
		}
		on := bh+2*emptyPad <= h
		if on != v.emptyIconOn {
			v.emptyIconOn = on
			if on {
				v.emptyBody.Insert(0, v.emptyIcon)
			} else {
				v.emptyIcon.Remove()
			}
		}
		if !on {
			bh -= emptyIconH
		}
		v.emptyTop.H(max(0, (h-bh)/2-emptyPad-20))
	})
}

func (v *View) openShortcuts() {
	rows := caution.Grid([]caution.GridCol{{Px: 120}, {Weight: 1, Align: "stretch"}}).ColGap(14).RowGap(10).
		Anchor(caution.A{Left: px(24), Right: px(24), Top: px(18)})
	for _, h := range [][2]string{
		{platform.ModLabel + "K", "Commands: every action and session"}, {platform.ModLabel + "F", "Find text in the open session"}, {platform.ModLabel + "G  " + platform.ShiftLabel + platform.ModLabel + "G", "Next or previous match"}, {platform.ModLabel + "N", "New session"}, {platform.ModLabel + "L", "Write in the open session, or ask the dispatcher"}, {platform.ModLabel + "D", "Switch to the dispatcher"},
		{"J  K", "Move between sessions"}, {"Enter", "Open the selected session, write in the open one, or send the answers to a question"}, {platform.ModLabel + "1 … " + platform.ModLabel + "9", "A tab in Settings"},
		{"A  " + platform.ModLabel + "Y", "Allow what the selected or first waiting session asks"}, {platform.ShiftLabel + "A  " + platform.ShiftLabel + platform.ModLabel + "Y", "Always allow it for that session"},
		{"D  " + platform.ShiftLabel + platform.ModLabel + "D", "Deny it"}, {platform.ModLabel + "J", "Jump to the next session that needs you"}, {".", "Interrupt the turn"},
		{platform.ModLabel + "E", "Edit the newest pending message"}, {platform.ShiftLabel + platform.ModLabel + "E", "Interrupt and send pending messages now"},
		{"C  " + platform.ShiftLabel + platform.ModLabel + "C", "Show what the session changed in its folder"}, {"↑  ↓  J  K", "In Changes, move between files"}, {"N  " + platform.ShiftLabel + "N", "In Changes, go to the next note, or the previous one"}, {"R", "Rename"}, {platform.ModLabel + platform.BackspaceLabel, "Remove"}, {"Esc", "Leave the message box, then back to all sessions"}, {platform.ModLabel + ",", "Settings"},
	} {
		rows.Add(caution.HStack().Kids(kbd(h[0])))
		rows.Add(caution.Label(h[1]).FontSize(13).Color("$inkDim"))
	}
	v.showDialog(caution.Dialog("Keyboard shortcuts").CardSize(520, 710).Kids(rows))
}
