package main

import (
	"cmp"
	"context"
	"encoding/json"
	"fmt"
	"os/exec"
	"regexp"
	"slices"
	"strings"
	"sync"
	"time"
)

var workSinceToolDef = map[string]any{"name": "work_since", "description": "What the user worked on in a time window, grouped by repo, as compact text: sessions started, finished or worked in (title, folder, branch, operator, goal, state, last reply), goals opened or closed, questions the user answered, the user's commits in those repos, and pull requests the user opened or merged when gh answers quickly. Archived sessions are included and tagged archived. Sessions the user removed are left out unless they ran as an operator.",
	"inputSchema": obj(map[string]any{
		"since": strProp("Start of the window, in local time: RFC3339, a date like 2026-12-04, today, yesterday (the previous working day, and the window is that day only when until is left out), or a weekday name such as monday (always a past day, never today)."),
		"until": strProp("End of the window, in the same forms; a day word means the end of that day. Leave out for now, or for the end of the day when since is yesterday."),
	}, "since")}

var weekdays = map[string]time.Weekday{}

func init() {
	for d := time.Sunday; d <= time.Saturday; d++ {
		n := strings.ToLower(d.String())
		weekdays[n], weekdays[n[:3]] = d, d
	}
}

func dayStart(t time.Time) time.Time {
	y, m, d := t.Date()
	return time.Date(y, m, d, 0, 0, 0, 0, t.Location())
}

func parseWhen(s string, now time.Time) (at, dayEnd time.Time, err error) {
	w := strings.ToLower(strings.TrimSpace(s))
	w = strings.TrimPrefix(w, "last ")
	today := dayStart(now)
	day := func(t time.Time) (time.Time, time.Time, error) { return t, t.AddDate(0, 0, 1), nil }
	switch w {
	case "today":
		return day(today)
	case "yesterday":
		back := 1
		switch today.Weekday() {
		case time.Monday:
			back = 3
		case time.Sunday:
			back = 2
		}
		return day(today.AddDate(0, 0, -back))
	case "now":
		return now, time.Time{}, nil
	}
	if wd, ok := weekdays[w]; ok {
		back := (int(today.Weekday()) - int(wd) + 7) % 7
		if back == 0 {
			back = 7
		}
		return day(today.AddDate(0, 0, -back))
	}
	if t, err := time.Parse(time.RFC3339, s); err == nil {
		return t, time.Time{}, nil
	}
	if t, err := time.ParseInLocation("2006-01-02", w, now.Location()); err == nil {
		return day(t)
	}
	return time.Time{}, time.Time{}, fmt.Errorf("%q is not a time: use RFC3339, a date like 2026-12-04, today, yesterday or a weekday name", s)
}

func workWindow(since, until string, now time.Time) (from, to time.Time, err error) {
	from, end, err := parseWhen(since, now)
	if err != nil {
		return
	}
	to = now
	switch {
	case strings.TrimSpace(until) != "":
		var uEnd time.Time
		if to, uEnd, err = parseWhen(until, now); err != nil {
			return
		}
		if !uEnd.IsZero() {
			to = uEnd
		}
	case strings.EqualFold(strings.TrimSpace(since), "yesterday"):
		to = end
	}
	if !from.Before(to) {
		return from, to, fmt.Errorf("the window from %s to %s is empty", from.Format(time.RFC3339), to.Format(time.RFC3339))
	}
	return from, to, nil
}

func inWindow(t, from, to time.Time) bool { return !t.IsZero() && !t.Before(from) && t.Before(to) }

type workSession struct {
	title, folder, branch, operator, goal, state, reply, outcome string
	tags                                                         []string
}

type workQuestion struct{ session, ask, answer string }

type workRepo struct {
	path, host, key string
	sessions        []workSession
	questions       []workQuestion
	commits         []string
	prs             []string
}

func (h *Hub) workSince(from, to time.Time) string {
	set := h.Settings()
	repos := map[string]*workRepo{}
	var order []*workRepo
	repoFor := func(host, path, key string) *workRepo {
		id := host + "\x00" + cmp.Or(path, key)
		r := repos[id]
		if r == nil {
			r = &workRepo{path: path, host: host, key: key}
			repos[id], order = r, append(order, r)
		}
		return r
	}
	goalOpened := map[string]time.Time{}
	seen := map[string]bool{}
	for _, a := range append(h.Agents(), h.Archived()...) {
		if m := a.Snapshot().Meta; !m.Archived.IsZero() && m.Archived.Before(from) && !inWindow(m.Created, from, to) {
			seen[m.ID] = true
			continue
		}
		h.readArchived(a)
		s := a.Snapshot()
		m := s.Meta
		seen[m.ID] = true
		if m.Goal != "" && (goalOpened[m.Goal].IsZero() || m.Created.Before(goalOpened[m.Goal])) {
			goalOpened[m.Goal] = m.Created
		}
		root := cmp.Or(m.Repo, m.Cwd)
		r := repoFor(m.Host, root, "")
		ws, qs, ok := windowWork(s, from, to)
		if !ok {
			continue
		}
		if o, found := set.operator(m.Operator); found {
			ws.operator = o.Name
		}
		if !m.Archived.IsZero() {
			ws.tags = append(ws.tags, "archived")
		}
		r.sessions = append(r.sessions, ws)
		r.questions = append(r.questions, qs...)
	}
	var byKey map[string]*workRepo
	for _, o := range set.Operators {
		runs, _ := operatorStore(o.ID).Runs()
		for _, run := range runs {
			if seen[run.Session] || !inWindow(run.Date, from, to) {
				continue
			}
			if byKey == nil {
				byKey = map[string]*workRepo{}
				for _, r := range slices.Clone(order) {
					if k := repoKeyOf(Meta{Host: r.host, Repo: r.path, Cwd: r.path}); k != "" {
						byKey[k] = r
					}
				}
			}
			r := byKey[run.Repo]
			if r == nil {
				r = repoFor("", "", cmp.Or(run.Repo, "no repo"))
			}
			r.sessions = append(r.sessions, workSession{title: run.Title, operator: o.Name, goal: run.Goal, outcome: clipRunes(oneLine(run.Outcome), 200), tags: []string{"started", "removed"}})
		}
	}
	var opened, closed []string
	for g, at := range goalOpened {
		if inWindow(at, from, to) {
			opened = append(opened, g)
		}
		if inWindow(h.GoalDoneAt(g), from, to) {
			closed = append(closed, g)
		}
	}
	slices.Sort(opened)
	slices.Sort(closed)

	var wg sync.WaitGroup
	for _, r := range order {
		if r.path == "" || r.host != "" {
			continue
		}
		wg.Add(1)
		go func() {
			defer wg.Done()
			r.commits = userCommits(r.path, from, to)
			r.prs = userPRs(r.path, from, to)
		}()
	}
	wg.Wait()

	var b strings.Builder
	fmt.Fprintf(&b, "Window %s to %s, local time.\n", from.Local().Format("Mon 2 Jan 15:04"), to.Local().Format("Mon 2 Jan 15:04"))
	if len(opened) > 0 {
		fmt.Fprintf(&b, "Goals opened: %s\n", strings.Join(opened, ", "))
	}
	if len(closed) > 0 {
		fmt.Fprintf(&b, "Goals closed: %s\n", strings.Join(closed, ", "))
	}
	empty := len(opened)+len(closed) == 0
	for _, r := range order {
		if len(r.sessions)+len(r.questions)+len(r.commits)+len(r.prs) == 0 {
			continue
		}
		name := cmp.Or(shortPathOn(r.host, r.path), r.key)
		if r.host != "" {
			name += " on " + r.host
		}
		fmt.Fprintf(&b, "\n%s\n", name)
		for _, s := range r.sessions {
			empty = false
			parts := []string{s.title + " [" + strings.Join(s.tags, ", ") + "]"}
			for _, f := range [][2]string{{"folder", s.folder}, {"branch", s.branch}, {"operator", s.operator}, {"goal", s.goal}, {"state", s.state}} {
				if f[1] != "" {
					parts = append(parts, f[0]+" "+f[1])
				}
			}
			b.WriteString("- " + strings.Join(parts, ", "))
			if s.reply != "" {
				fmt.Fprintf(&b, "\n  reply: %s", s.reply)
			}
			if s.outcome != "" {
				fmt.Fprintf(&b, "\n  outcome: %s", s.outcome)
			}
			b.WriteString("\n")
		}
		for _, q := range r.questions {
			fmt.Fprintf(&b, "- answered in %s: %s -> %s\n", q.session, q.ask, q.answer)
		}
		if len(r.commits) > 0 {
			empty = false
			fmt.Fprintf(&b, "commits:\n  %s\n", strings.Join(r.commits, "\n  "))
		}
		if len(r.prs) > 0 {
			fmt.Fprintf(&b, "pull requests:\n  %s\n", strings.Join(r.prs, "\n  "))
		}
	}
	if empty {
		b.WriteString("Nothing recorded in this window.\n")
	}
	return strings.TrimSpace(b.String())
}

func windowWork(s Snapshot, from, to time.Time) (workSession, []workQuestion, bool) {
	m := s.Meta
	started := inWindow(m.Created, from, to)
	worked, after := false, false
	var reply string
	var qs []workQuestion
	for _, e := range s.Entries {
		undatedReplay := e.At.IsZero()
		if !undatedReplay && !e.At.Before(to) {
			after = true
		}
		if undatedReplay && !started || !undatedReplay && !inWindow(e.At, from, to) {
			continue
		}
		worked = true
		switch {
		case e.Kind == EntryAssistant:
			reply = e.Text
		case e.Kind == EntryUser && strings.HasPrefix(e.Text, reflectLead):
			reply = ""
		case e.Kind == EntryTool && len(e.Questions) > 0 && e.Detail != "":
			ask := e.Questions[0].Question
			if len(e.Questions) > 1 {
				ask = fmt.Sprintf("%s (+%d more)", ask, len(e.Questions)-1)
			}
			qs = append(qs, workQuestion{session: m.Title, ask: clipRunes(oneLine(ask), 120), answer: clipRunes(oneLine(chosen(e.Detail)), 120)})
		}
	}
	if !started && !worked {
		return workSession{}, nil, false
	}
	ws := workSession{title: m.Title, branch: cmp.Or(s.Branch, m.WorkBranch), goal: m.Goal, reply: clipRunes(oneLine(reply), 240)}
	if started {
		ws.tags = append(ws.tags, "started")
	}
	busy := s.State == Working || s.State == Starting || s.State == NeedsYou || s.State == Background
	switch {
	case worked && !after && !busy:
		ws.tags = append(ws.tags, "finished")
	case worked:
		ws.tags = append(ws.tags, "worked in")
	}
	if !after && !(s.State == Done && slices.Contains(ws.tags, "finished")) {
		ws.state = s.State.String()
	}
	if m.Cwd != cmp.Or(m.Repo, m.Cwd) {
		ws.folder = shortPathOn(m.Host, m.Cwd)
	}
	return ws, qs, true
}

var chosenRe = regexp.MustCompile(`"="([^"]*)"`)

func chosen(detail string) string {
	var out []string
	for _, m := range chosenRe.FindAllStringSubmatch(detail, -1) {
		out = append(out, m[1])
	}
	if len(out) == 0 {
		return detail
	}
	return strings.Join(out, "; ")
}

const maxCommits = 15

func userCommits(dir string, from, to time.Time) []string {
	email, err := git(dir, nil, "config", "user.email")
	if err != nil || strings.TrimSpace(email) == "" {
		return nil
	}
	out, err := git(dir, nil, "log", "--all", "--no-merges", "--author="+strings.TrimSpace(email),
		"--since="+from.Format(time.RFC3339), "--until="+to.Format(time.RFC3339), "--format=%h %s", "-n", fmt.Sprint(maxCommits+1))
	if err != nil {
		return nil
	}
	var lines []string
	for _, l := range strings.Split(strings.TrimSpace(out), "\n") {
		if l = strings.TrimSpace(l); l != "" {
			lines = append(lines, clipRunes(l, 100))
		}
	}
	if len(lines) > maxCommits {
		lines = append(lines[:maxCommits], "and more")
	}
	return lines
}

func userPRs(dir string, from, to time.Time) []string {
	if _, err := exec.LookPath("gh"); err != nil {
		return nil
	}
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, "gh", "pr", "list", "--author", "@me", "--state", "all", "--limit", "30",
		"--search", "updated:>="+from.UTC().Format("2006-01-02"), "--json", "number,title,createdAt,mergedAt")
	cmd.Dir = dir
	out, err := cmd.Output()
	if err != nil {
		return nil
	}
	var prs []struct {
		Number    int       `json:"number"`
		Title     string    `json:"title"`
		CreatedAt time.Time `json:"createdAt"`
		MergedAt  time.Time `json:"mergedAt"`
	}
	if json.Unmarshal(out, &prs) != nil {
		return nil
	}
	var lines []string
	for _, p := range prs {
		var what []string
		if inWindow(p.CreatedAt, from, to) {
			what = append(what, "opened")
		}
		if inWindow(p.MergedAt, from, to) {
			what = append(what, "merged")
		}
		if len(what) > 0 {
			lines = append(lines, fmt.Sprintf("#%d %s: %s", p.Number, strings.Join(what, " and "), clipRunes(p.Title, 100)))
		}
	}
	return lines
}
