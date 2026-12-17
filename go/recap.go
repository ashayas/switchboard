package main

import (
	"cmp"
	"fmt"
	"slices"
	"strconv"
	"strings"

	caution "github.com/nullentropy/caution"
)

type goalRecap struct {
	goal     string
	cost     spend
	sessions int
	files    int
	commits  int
	open     []string
	failed   []string
}

func (h *Hub) recapGoal(goal string, list []*Agent) goalRecap {
	r := goalRecap{goal: goal, sessions: len(list)}
	files := map[string]bool{}
	type base struct {
		m   Meta
		top string
	}
	bases := map[string]base{}
	for _, a := range list {
		s := a.Snapshot()
		r.cost.add(s)
		top := cmp.Or(s.Meta.Worktree, s.Meta.Repo)
		for p := range a.changedFiles() {
			files[s.Meta.Host+"\x00"+top+"\x00"+p] = true
		}
		if s.State == Failed {
			r.failed = append(r.failed, s.Meta.Title+" failed")
		}
		if left := h.openWork(a); left != "" {
			r.open = append(r.open, s.Meta.Title+" has "+left)
		}
		if top != "" && firstCheckpoint(s.Meta.Checkpoints) != "" {
			key := s.Meta.Host + "\x00" + top
			if b, ok := bases[key]; !ok || s.Meta.Created.Before(b.m.Created) {
				bases[key] = base{s.Meta, top}
			}
		}
	}
	r.files = len(files)
	for _, b := range bases {
		out, err := metaOps(b.m).Git(b.top, nil, "rev-list", "--count", firstCheckpoint(b.m.Checkpoints)+"..HEAD")
		if n, perr := strconv.Atoi(out); err == nil && perr == nil {
			r.commits += n
		}
	}
	r.open = append(r.failed, r.open...)
	return r
}

func (h *Hub) recaps() []goalRecap {
	byGoal := map[string][]*Agent{}
	done := map[string]bool{}
	for _, a := range h.Agents() {
		if a == h.Dispatcher {
			continue
		}
		s := a.Snapshot()
		if g := s.Meta.Goal; g != "" && !h.GoalDone(g) {
			byGoal[g] = append(byGoal[g], a)
			done[g] = (len(byGoal[g]) == 1 || done[g]) && finished(s.State)
		}
	}
	var out []goalRecap
	for g, list := range byGoal {
		if done[g] && len(list) > 1 {
			out = append(out, h.recapGoal(g, list))
		}
	}
	slices.SortFunc(out, func(a, b goalRecap) int { return strings.Compare(a.goal, b.goal) })
	return out
}

func (v *View) recapFor(goal string) *goalRecap {
	for i := range v.recapList {
		if v.recapList[i].goal == goal {
			return &v.recapList[i]
		}
	}
	return nil
}

func (v *View) checkRecaps() {
	var key strings.Builder
	for _, a := range v.order {
		if t := v.tiles[a]; t != nil && t.snap.Meta.Goal != "" {
			fmt.Fprintf(&key, "%s\x00%s\x00%d\x00%v\x00", t.snap.Meta.ID, t.snap.Meta.Goal, t.state, v.hub.GoalDone(t.snap.Meta.Goal))
		}
	}
	if v.recapping || key.String() == v.recapKey {
		return
	}
	v.recapKey, v.recapping = key.String(), true
	go func() {
		list := v.hub.recaps()
		v.s.Update(func() {
			v.recapping = false
			if v.recapSeen != nil && v.native && !slices.Contains(v.set.NotifyOff, "goal") {
				for _, r := range list {
					if !v.recapSeen[r.goal] {
						go v.hub.postOS(r.goal, "Every session has finished.")
					}
				}
			}
			v.recapSeen = map[string]bool{}
			for _, r := range list {
				v.recapSeen[r.goal] = true
			}
			v.recapList = list
			if v.recapPop != nil {
				v.openRecap(v.recapGoal, v.recapChip)
			}
			v.layoutWall()
			v.checkRecaps()
		})
	}()
}

const recapW = 460

func (v *View) openRecap(goal string, chip *caution.Node) {
	v.closeRecap()
	r := v.recapFor(goal)
	if r == nil {
		return
	}
	box := v.recapCard(*r).W(recapW)
	v.recapPop, v.recapGoal, v.recapChip = caution.Panel().Anchor(fill()).Kids(
		caution.Glass().Anchor(fill()).OnPick(func(_, _ float64, _ *caution.Node) { v.closeRecap() }),
		box,
	), goal, chip
	pop := v.recapPop
	var body, at [4]float64
	left := 2
	place := func() {
		if left--; left > 0 || v.recapPop != pop {
			return
		}
		x := min(at[0]-body[0], body[2]-recapW-12)
		box.Anchor(caution.A{Left: px(max(x, 12)), Top: px(at[1] + at[3] - body[1] + 6)})
		v.body.Add(pop)
	}
	v.body.Bounds(func(x, y, w, h float64) { body = [4]float64{x, y, w, h}; place() })
	chip.Bounds(func(x, y, w, h float64) { at = [4]float64{x, y, w, h}; place() })
}

func (v *View) closeRecap() {
	if v.recapPop != nil {
		v.recapPop.Remove()
		v.recapPop, v.recapGoal, v.recapChip = nil, "", nil
	}
}

func (v *View) recapCard(r goalRecap) *caution.Node {
	stats := []string{plural(r.sessions, "session"), plural(r.files, "file") + " changed", plural(r.commits, "commit")}
	if !r.cost.unknown() {
		stats = append([]string{r.cost.String()}, stats...)
	}
	body := caution.VStack().Gap(4).Align("start")
	if len(r.open) == 0 {
		body.Add(caution.Label("Nothing left open.").FontSize(12).Color("$stReady"))
	} else {
		body.Add(caution.Label("Left open").FontSize(11).Weight(650).Color("$inkDim"))
		for i, o := range r.open {
			color := "$stNeed"
			if i < len(r.failed) {
				color = "$stFail"
			}
			body.Add(caution.HStack().Gap(6).Align("center").Kids(
				caution.Panel().W(6).H(6).Radius(3).Bg(color),
				caution.Label(clip(o, 64)).FontSize(12).Color("$ink")))
		}
	}
	name := r.goal
	lines := 1
	if len(r.open) > 0 {
		lines = 1 + len(r.open)
	}
	show := "Show its sessions"
	if v.goal == name {
		show = "Show all goals"
	}
	h := 14 + 20 + 10 + 18 + 10 + float64(lines)*18 + float64(lines-1)*4 + 10 + 30 + 14
	return caution.Panel().H(h).Bg("$panel").Radius(12).Border("$edgeSoft", 1).Shadow(18, 0, 6, "#00000040").Kids(caution.VStack().Gap(10).Pad(14).Align("stretch").Anchor(fill()).Kids(
		caution.HStack().Gap(8).Align("center").Kids(
			icon(icCheck, 15, "$stReady"),
			caution.Label("Every session of "+clip(name, 32)+" has finished").FontSize(14).Weight(620),
		),
		caution.Label(strings.Join(stats, "  ·  ")).FontSize(12).Mono().Color("$inkDim"),
		body,
		caution.HStack().Gap(8).Align("center").Kids(
			caution.Button(show).OnClick(func() { v.closeRecap(); v.filterGoal(name) }),
			caution.Panel().Fill(1),
			caution.Button("Remove…").OnClick(func() { v.closeRecap(); v.confirmRemoveGoal(name) }),
			caution.Button("Goal done").Primary().OnClick(func() { v.closeRecap(); v.markGoalDone(name) }),
		),
	))
}
