package main

import (
	"context"
	"encoding/json"
	"errors"
	"io/fs"
	"maps"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	caution "github.com/nullentropy/caution"

	"switchboard/platform"
)

type cleanSession struct {
	a           *Agent
	title, goal string
	finished    bool
	keep        []string
}

type cleanRow struct {
	goal     string
	sessions []cleanSession
}

type cleanPlan struct {
	archive bool
	rows    []cleanRow
}

type cleanFacts struct {
	open       string
	openPR     string
	pushedNoPR string
	asks       bool
	servers    []platform.Server
	unchecked  []string
}

func keepReasons(f cleanFacts) []string {
	var out []string
	if f.open != "" {
		out = append(out, f.open)
	}
	if f.openPR != "" {
		out = append(out, "open PR "+f.openPR)
	}
	if f.pushedNoPR != "" {
		out = append(out, f.pushedNoPR+" is pushed with no PR")
	}
	if f.asks {
		out = append(out, "its last reply asks you something")
	}
	for _, s := range f.servers {
		out = append(out, s.Name+" is serving on port "+strconv.Itoa(s.Port))
	}
	if len(f.unchecked) > 0 {
		out = append(out, "could not check "+andList(f.unchecked))
	}
	return out
}

func (r cleanRow) title() string {
	if r.goal != "" {
		return r.goal
	}
	return r.sessions[0].title
}

func (r cleanRow) reasons() []string {
	var out []string
	for _, s := range r.sessions {
		for _, k := range s.keep {
			if r.goal != "" {
				k = s.title + ": " + k
			}
			out = append(out, k)
		}
	}
	return out
}

func (r cleanRow) clear() bool { return len(r.reasons()) == 0 }

func planCleanup(list []cleanSession) []cleanRow {
	var rows []cleanRow
	byGoal := map[string][]cleanSession{}
	for _, s := range list {
		if s.goal != "" {
			byGoal[s.goal] = append(byGoal[s.goal], s)
		} else if s.finished {
			rows = append(rows, cleanRow{sessions: []cleanSession{s}})
		}
	}
	for _, g := range slices.Sorted(maps.Keys(byGoal)) {
		if !slices.ContainsFunc(byGoal[g], func(s cleanSession) bool { return !s.finished }) {
			rows = append(rows, cleanRow{goal: g, sessions: byGoal[g]})
		}
	}
	sortRows(rows)
	return rows
}

func sortRows(rows []cleanRow) {
	slices.SortStableFunc(rows, func(a, b cleanRow) int {
		if a.clear() != b.clear() {
			return map[bool]int{true: -1, false: 1}[a.clear()]
		}
		return strings.Compare(a.title(), b.title())
	})
}

var (
	askPhrases = []string{"open question", "questions for you", "question for you", "decisions for you", "decision for you",
		"decisions needed", "decision needed", "decisions to make", "needs a decision", "need a decision", "for you to decide",
		"need your", "needs your", "your call", "let me know", "want me to", "would you like", "do you want", "should i ",
		"please confirm", "before i proceed", "waiting on you", "awaiting your"}
	askHeading = regexp.MustCompile(`(?i)^(#+|\*\*|__)\s*(open )?(decisions?|questions?)\b`)
)

func replyAsks(text string) bool {
	lower := strings.ToLower(text)
	for _, p := range askPhrases {
		if strings.Contains(lower, p) {
			return true
		}
	}
	fence := false
	for _, line := range strings.Split(text, "\n") {
		line = strings.TrimSpace(line)
		if strings.HasPrefix(line, "```") {
			fence = !fence
			continue
		}
		if fence {
			continue
		}
		if askHeading.MatchString(line) || strings.HasSuffix(strings.TrimRight(line, "*_)\" "), "?") {
			return true
		}
	}
	return false
}

func lastReplyAsks(entries []Entry) bool {
	for i := len(entries) - 1; i >= 0; i-- {
		switch entries[i].Kind {
		case EntryUser:
			return false
		case EntryAssistant:
			return replyAsks(entries[i].Text)
		}
	}
	return false
}

func andList(xs []string) string {
	switch len(xs) {
	case 0:
		return ""
	case 1:
		return xs[0]
	}
	return strings.Join(xs[:len(xs)-1], ", ") + " and " + xs[len(xs)-1]
}

// interrupted is not finished because a restart marks every mid-turn session interrupted
func finished(s State) bool {
	switch s {
	case Done, Ended, Failed:
		return true
	}
	return false
}

func (h *Hub) openWork(a *Agent) string {
	m := a.Snapshot().Meta
	if m.Repo == "" {
		return ""
	}
	w := h.work(a)
	if w.Err != "" {
		if m.Worktree == "" && folderGone(m) {
			return ""
		}
		return "work Switchboard could not check"
	}
	files := w.Files
	if m.Worktree == "" {
		files = ownFiles(files, a.changedFiles())
	}
	var parts []string
	n := 0
	for _, f := range files {
		if f.Status == "uncommitted" {
			n++
		}
	}
	if n > 0 {
		parts = append(parts, plural(n, "uncommitted file"))
	}
	if w.Left != "" {
		parts = append(parts, w.Left)
	}
	return strings.Join(parts, " and ")
}

func folderGone(m Meta) bool {
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	_, err := hosts.get(m.Host).Stat(ctx, m.Cwd)
	return errors.Is(err, fs.ErrNotExist)
}

// A shared checkout's work list includes every change since the session began,
// most of them made by other sessions or by hand.
func ownFiles(files []fileWork, mine map[string]bool) []fileWork {
	var out []fileWork
	for _, f := range files {
		if mine[f.Path] {
			out = append(out, f)
		}
	}
	return out
}

func (h *Hub) branchState(m Meta) (openPR, pushedNoPR string, err error) {
	if m.Worktree == "" || m.Repo == "" || m.Cloud != nil {
		return "", "", nil
	}
	ops := metaOps(m)
	out, err := ops.Git(worktreeTop(m), nil, "rev-parse", "--abbrev-ref", "HEAD")
	branch := strings.TrimSpace(out)
	if err != nil || branch == "" || branch == "HEAD" {
		return "", "", err
	}
	remote := "refs/remotes/origin/" + branch
	if _, err := ops.Git(m.Repo, nil, "rev-parse", "--verify", "--quiet", remote); err != nil {
		return "", "", nil
	}
	files, err := ops.Git(m.Repo, nil, "diff", "--name-only", "HEAD..."+remote)
	if err != nil {
		return "", "", err
	}
	if strings.TrimSpace(files) == "" {
		return "", "", nil
	}
	left, err := ops.Git(m.Repo, nil, append([]string{"diff", "--name-only", "HEAD", remote, "--"}, strings.Fields(files)...)...)
	if err != nil {
		return "", "", err
	}
	if strings.TrimSpace(left) == "" {
		return "", "", nil
	}
	url, _ := ops.Git(m.Repo, nil, "remote", "get-url", "origin")
	cli := forgeCLI(url)
	if cli == "" {
		return "", branch, nil
	}
	if p, err := whichOn(m.Host, nil, cli); err != nil || p == "" {
		return "", "", errors.New(cli + " is not installed")
	}
	state, link, err := h.prState(m, cli, branch)
	switch {
	case err != nil:
		return "", "", err
	case state == "":
		return "", branch, nil
	case state == "open" || state == "opened":
		return link, "", nil
	}
	return "", "", nil
}

func (h *Hub) prState(m Meta, cli, branch string) (state, url string, err error) {
	var v struct {
		State string `json:"state"`
		URL   string `json:"url"`
		Web   string `json:"web_url"`
	}
	var out string
	if cli == "glab" {
		out, err = h.forge(m, "", "glab", "mr", "view", branch, "--output", "json")
		if err != nil && (strings.Contains(err.Error(), "no open merge request") || strings.Contains(err.Error(), "not found")) {
			return "", "", nil
		}
	} else {
		out, err = h.forge(m, "", "gh", "pr", "view", branch, "--json", "state,url")
		if err != nil && strings.Contains(err.Error(), "no pull requests found") {
			return "", "", nil
		}
	}
	if err != nil {
		return "", "", err
	}
	if err := json.Unmarshal([]byte(out), &v); err != nil {
		return "", "", err
	}
	if v.URL == "" {
		v.URL = v.Web
	}
	return strings.ToLower(v.State), v.URL, nil
}

func (h *Hub) cleanFactsOf(a *Agent) cleanFacts {
	s := a.Snapshot()
	m := s.Meta
	f := cleanFacts{open: h.openWork(a), asks: lastReplyAsks(s.Entries)}
	if f.open == "work Switchboard could not check" {
		f.open, f.unchecked = "", append(f.unchecked, "its git work")
	}
	var err error
	if f.openPR, f.pushedNoPR, err = h.branchState(m); err != nil {
		f.unchecked = append(f.unchecked, "its PR")
	}
	if m.Host == "" && m.Worktree != "" && m.Cloud == nil {
		if f.servers, err = platform.ServersIn(m.Worktree); err != nil {
			f.unchecked = append(f.unchecked, "for running servers")
		}
	}
	return f
}

func (h *Hub) cleanupPlan() cleanPlan {
	var list []cleanSession
	for _, a := range h.Agents() {
		if a == h.Dispatcher {
			continue
		}
		s := a.Snapshot()
		list = append(list, cleanSession{a: a, title: s.Meta.Title, goal: s.Meta.Goal, finished: finished(s.State)})
	}
	rows := planCleanup(list)
	var wg sync.WaitGroup
	gate := make(chan struct{}, 6)
	for i := range rows {
		for j := range rows[i].sessions {
			wg.Add(1)
			go func(s *cleanSession) {
				defer wg.Done()
				gate <- struct{}{}
				defer func() { <-gate }()
				s.keep = keepReasons(h.cleanFactsOf(s.a))
			}(&rows[i].sessions[j])
		}
	}
	wg.Wait()
	sortRows(rows)
	return cleanPlan{archive: h.Settings().cleanArchives(), rows: rows}
}

func (h *Hub) cleanRows(rows []cleanRow, archive bool) string {
	n, waiting := 0, 0
	for _, r := range rows {
		if r.goal != "" {
			if archive {
				n += h.ArchiveGoal(r.goal, true)
			} else {
				n += h.RemoveGoal(r.goal, true, true)
			}
			waiting += len(h.goalSessions(r.goal))
			continue
		}
		a := r.sessions[0].a
		if archive {
			if h.archiveInBulk(a) {
				n++
			} else {
				waiting++
			}
			continue
		}
		m := a.Snapshot().Meta
		drop := false
		if m.Worktree != "" {
			left, err := worktreeLeftovers(m)
			drop = err == nil && left == ""
		}
		if h.removeInBulk(a, drop) {
			n++
		} else {
			waiting++
		}
	}
	return cleanResult(archive, n, waiting)
}

func (h *Hub) cleanWall() string {
	p := h.cleanupPlan()
	var rows []cleanRow
	for _, r := range p.rows {
		if r.clear() {
			rows = append(rows, r)
		}
	}
	return h.cleanRows(rows, p.archive)
}

func cleanResult(archive bool, done, reflecting int) string {
	verb := map[bool]string{true: "Archived ", false: "Cleared "}[archive]
	switch {
	case done > 0 && reflecting > 0:
		return verb + plural(done, "session") + ". " + leaveAfterReflecting(reflecting)
	case done > 0:
		return verb + plural(done, "session") + "."
	case reflecting > 0:
		return leaveAfterReflecting(reflecting)
	}
	return "Nothing to clean up."
}

func (v *View) cleanUp() {
	if v.cleanBusy {
		return
	}
	status := caution.Label("Checking finished sessions for unfinished work…").FontSize(13).Color("$inkDim").Wrap().
		Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16)})
	d := caution.Dialog("Clean up").CardSize(560, 180).Kids(status,
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(18)}).Kids(caution.Button("Cancel").OnClick(v.closeDialog)))
	v.showDialog(d)
	go func() {
		p := v.hub.cleanupPlan()
		v.s.Update(func() {
			if v.dialog == d {
				v.showCleanPlan(p)
			}
		})
	}()
}

func (v *View) showCleanPlan(p cleanPlan) {
	verb := map[bool]string{true: "Archive", false: "Remove"}[p.archive]
	if len(p.rows) == 0 {
		v.showDialog(caution.Dialog("Clean up").CardSize(440, 150).Kids(
			caution.Label("No finished sessions to clean up.").FontSize(13).Color("$inkDim").Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16)}),
			caution.HStack().Anchor(caution.A{Right: px(20), Bottom: px(18)}).Kids(caution.Button("Close").Primary().OnClick(v.closeDialog))))
		return
	}
	picked := make([]bool, len(p.rows))
	act := caution.Button(verb).Primary()
	count := func() {
		n := 0
		for _, b := range picked {
			if b {
				n++
			}
		}
		act.SetLabel(map[bool]string{true: verb, false: verb + " " + strconv.Itoa(n)}[n == 0])
	}
	list := caution.VStack().Gap(10).Align("stretch").Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)})
	height := 104.0
	heading := func(text string) {
		list.Add(caution.Label(text).FontSize(12).Weight(650).Color("$inkDim"))
		height += 28
	}
	for i, r := range p.rows {
		if i == 0 && r.clear() {
			heading("Finished, nothing left to do")
		}
		if !r.clear() && (i == 0 || p.rows[i-1].clear()) {
			heading("Kept, unless you tick them")
		}
		picked[i] = r.clear()
		label := r.title()
		if r.goal != "" {
			label = "Goal: " + r.goal + " (" + plural(len(r.sessions), "session") + ")"
		}
		row := caution.VStack().Gap(2).Align("stretch").Kids(
			caution.Checkbox(label, picked[i]).OnToggle(func(b bool) { picked[i] = b; count() }))
		for _, why := range r.reasons() {
			row.Add(caution.HStack().Align("start").Kids(caution.Panel().W(26).H(1),
				caution.Label(why).FontSize(12).Color("$stNeed").Wrap().Fill(1)))
			height += 20
		}
		list.Add(row)
		height += 36
	}
	count()
	act.OnClick(func() {
		var rows []cleanRow
		for i, r := range p.rows {
			if picked[i] {
				rows = append(rows, r)
			}
		}
		if len(rows) == 0 {
			return
		}
		v.closeDialog()
		v.cleanBusy = true
		v.drawClean()
		go func() {
			msg := v.hub.cleanRows(rows, p.archive)
			v.s.Update(func() {
				v.cleanBusy = false
				v.drawClean()
				v.checkCleanup()
				v.toast(msg)
			})
		}()
	})
	v.showDialog(caution.Dialog("Clean up").CardSize(560, min(600, height)).Kids(
		caution.Scroll().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(12), Bottom: px(64)}).Kids(list),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(18)}).Kids(
			caution.Button("Cancel").OnClick(v.closeDialog), act),
	))
}

const cleanIconW = 28.0

func (v *View) buildClean() {
	v.cleanIcon = newMark(v.set, nil, icBroom, 14, "$inkDim")
	v.cleanIcon.box.Anchor(caution.A{CenterX: px(0), CenterY: px(0)})
	v.cleanPick = caution.Glass().HoverFill("$hover").Anchor(fill()).OnPick(func(_, _ float64, _ *caution.Node) { v.cleanUp() })
	v.cleanBtn = caution.Panel().W(cleanIconW).H(cleanIconW).Radius(7).Bg("$panelAlt").Border("$edgeSoft", 1).Kids(v.cleanIcon.box, v.cleanPick)
	v.drawClean()
}

func (v *View) drawClean() {
	if v.cleanPick == nil {
		return
	}
	if v.cleanBusy {
		v.cleanIcon.set(v.set, icLoader, "$stWork")
		v.cleanPick.Tip("Cleaning up…")
	} else {
		v.cleanIcon.set(v.set, icBroom, "$inkDim")
		v.cleanPick.Tip("Clean up finished sessions")
	}
}

func (v *View) checkCleanup() {
	var list []cleanSession
	for _, a := range v.order {
		if t := v.tiles[a]; t != nil && a != v.hub.Dispatcher {
			list = append(list, cleanSession{title: t.snap.Meta.Title, goal: t.snap.Meta.Goal, finished: finished(t.state)})
		}
	}
	if some := len(planCleanup(list)) > 0; some != v.cleanable {
		v.cleanable = some
		v.fitHeader()
	}
}
