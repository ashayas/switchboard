package main

import (
	"fmt"
	"slices"
	"strings"
	"time"

	caution "github.com/nullentropy/caution"
)

type doneGoal struct {
	name     string
	at       time.Time
	stamped  bool
	sessions int
	cost     spend
	preview  []caution.Span
}

func (s Snapshot) lastActive() time.Time {
	if s.LastAt.After(s.Meta.Created) {
		return s.LastAt
	}
	return s.Meta.Created
}

func (v *View) doneGoals() []doneGoal {
	byName := map[string]*doneGoal{}
	latest := map[string]time.Time{}
	var list []*doneGoal
	for _, a := range v.order {
		t := v.tiles[a]
		if t == nil || !v.hub.GoalDone(t.snap.Meta.Goal) {
			continue
		}
		name := t.snap.Meta.Goal
		g := byName[name]
		if g == nil {
			g = &doneGoal{name: name, at: v.hub.GoalDoneAt(name)}
			g.stamped = !g.at.IsZero()
			byName[name] = g
			list = append(list, g)
		}
		g.sessions++
		g.cost.add(t.snap)
		if at := t.snap.lastActive(); g.sessions == 1 || at.After(latest[name]) {
			latest[name] = at
			g.preview = oneLineSpans(markdownSpans(lastReply(t.snap.Entries)))
		}
	}
	out := make([]doneGoal, 0, len(list))
	for _, g := range list {
		if !g.stamped {
			g.at = latest[g.name]
		}
		out = append(out, *g)
	}
	sortDoneGoals(out)
	return out
}

func sortDoneGoals(gs []doneGoal) {
	slices.SortStableFunc(gs, func(a, b doneGoal) int {
		switch {
		case a.at.IsZero() != b.at.IsZero():
			if a.at.IsZero() {
				return 1
			}
			return -1
		case !a.at.Equal(b.at):
			return b.at.Compare(a.at)
		}
		return strings.Compare(a.name, b.name)
	})
}

func agoLabel(at, now time.Time) string {
	if at.IsZero() {
		return ""
	}
	d := now.Sub(at)
	switch {
	case d < time.Minute:
		return "just now"
	case d < time.Hour:
		return fmt.Sprintf("%dm ago", int(d.Minutes()))
	case d < 24*time.Hour:
		return fmt.Sprintf("%dh ago", int(d.Hours()))
	case d < 7*24*time.Hour:
		return fmt.Sprintf("%dd ago", int(d.Hours()/24))
	}
	at = at.In(now.Location())
	if at.Year() != now.Year() {
		return at.Format("Jan 2, 2006")
	}
	return at.Format("Mon Jan 2")
}

func (v *View) openDoneGoals() {
	if v.doneScreen == nil {
		v.doneList = caution.VStack().Gap(8).Pad(wallPad).Align("stretch").
			Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)})
		v.doneScreen = caution.Panel().Bg("$bg").Anchor(fill()).Kids(caution.DockPanel().Anchor(fill()).Kids(
			caution.Panel().Dock("top").H(56).Kids(
				caution.HStack().Gap(12).Align("center").Anchor(caution.A{Left: px(wallPad), CenterY: px(0)}).Kids(
					caution.Button("Back").Tip("Back to the wall (Esc)").OnClick(v.closeDoneGoals),
					icon(icCheck, 16, "$inkDim"),
					caution.Label("Done goals").FontSize(15).Weight(650),
				),
				caution.Panel().H(1).Bg("$edgeSoft").Anchor(caution.A{Left: px(0), Right: px(0), Bottom: px(0)}),
			),
			caution.Panel().Kids(
				caution.Glass().Anchor(fill()).OnPick(func(_, _ float64, _ *caution.Node) {}),
				caution.Scroll().Anchor(fill()).Kids(v.doneList),
			),
		))
	}
	v.closeFocus()
	v.drawDoneGoals()
	if v.doneScreen.Parent() == nil {
		v.field.Add(v.doneScreen)
	}
}

func (v *View) closeDoneGoals() {
	if v.doneScreen != nil {
		v.doneScreen.Remove()
	}
}

func (v *View) doneOpen() bool { return v.doneScreen != nil && v.doneScreen.Parent() != nil }

func (v *View) drawDoneGoals() {
	v.doneList.Clear()
	goals := v.doneGoals()
	if len(goals) == 0 {
		v.doneList.Add(caution.VStack().Gap(6).Align("center").Pad(60).Kids(
			icon(icCheck, 32, "$inkFaint"),
			caution.Label("No done goals").FontSize(17).Weight(650),
			caution.Label("Right-click a goal on the wall and choose Goal done to put it here.").FontSize(13).Color("$inkDim"),
		))
		return
	}
	now := time.Now()
	for _, g := range goals {
		name := g.name
		when := agoLabel(g.at, now)
		tip := "Done " + when
		switch {
		case when == "":
			when, tip = "Unknown", "Switchboard did not record when this goal was done"
		case !g.stamped:
			tip = "Done before Switchboard recorded the time. Its sessions were last active " + when
		}
		sessions := fmt.Sprintf("%d sessions", g.sessions)
		if g.sessions == 1 {
			sessions = "1 session"
		}
		preview, color := g.preview, "$inkDim"
		if len(preview) == 0 {
			preview, color = plainSpans("No reply yet"), "$inkFaint"
		}
		v.doneList.Add(caution.Panel().H(60).Bg("$panel").Radius(10).Border("$edgeSoft", 1).Clips().Kids(
			caution.Glass().HoverFill("$hover").Anchor(fill()).Tip(name+"  ·  Show this goal's sessions on the wall").
				OnPick(func(_, _ float64, _ *caution.Node) { v.showDoneGoal(name) }),
			caution.HStack().Gap(12).Align("center").Anchor(caution.A{Left: px(16), Right: px(12), CenterY: px(0)}).Kids(
				icon(icCheck, 15, "$inkFaint"),
				caution.VStack().Gap(4).Fill(1).Clips().Kids(
					caution.Label(clip(name, 60)).FontSize(14).Weight(620),
					previewText(preview, v.openLink).FontSize(12).Color(color),
				),
				caution.Label(when).FontSize(12).Color("$inkDim").Tip(tip),
				caution.Label(sessions).FontSize(12).Color("$inkFaint"),
				caution.Label(costLabel(g.cost)).FontSize(12).Mono().Color("$inkFaint").Tip(costTip(g.cost)),
				caution.Button("Reopen").Tip("Put "+name+" back on the wall").OnClick(func() { go v.hub.SetGoalDone(name, false, true) }),
				caution.Button("Remove").OnClick(func() { v.confirmRemoveGoal(name) }),
			),
		))
	}
}

func (v *View) showDoneGoal(name string) {
	v.closeDoneGoals()
	v.goal, v.doneFilter = name, true
	v.layoutWall()
}
