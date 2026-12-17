package main

import (
	_ "embed"
	"fmt"

	caution "github.com/nullentropy/caution"
)

//go:embed assets/menubar-idle.png
var menuBarIdle []byte

//go:embed assets/menubar-wait.png
var menuBarWait []byte

const (
	barCols      = 80
	barCmdLines  = 8
	barAskLines  = 4
	barOpenLabel = "Open in Switchboard"
)

type barSession struct {
	a     *Agent
	reqID string
	title string
	lines []string
	picks []barPick
}

type barPick struct {
	label   string
	allow   bool
	answers map[string]string
	open    bool
}

func barSessions(agents []*Agent, snaps []Snapshot) []barSession {
	var out []barSession
	for i, s := range snaps {
		if s.State != NeedsYou || len(s.Pending) == 0 {
			continue
		}
		p := s.Pending[0]
		b := barSession{a: agents[i], reqID: p.ReqID, title: clip(s.Meta.Title, 60)}
		if b.title == "" {
			b.title = providerName(s.Meta.Provider)
		}
		open := barPick{label: barOpenLabel, open: true}
		switch {
		case s.Meta.Cloud != nil || p.Tool == "ExitPlanMode":
			b.picks = []barPick{open}
		case len(p.Questions) == 0:
			lines, cut := wrapCommand(pendingDetail(p), barCols, barCmdLines)
			b.lines = append([]string{"Wants to " + plainTool(p.Tool, "")}, lines...)
			if cut {
				b.picks = []barPick{{label: "Deny"}, open}
			} else {
				b.picks = []barPick{{label: "Allow", allow: true}, {label: "Deny"}}
			}
		case len(p.Questions) == 1 && !p.Questions[0].MultiSelect && len(p.Questions[0].Options) > 0:
			q := p.Questions[0]
			b.lines, _ = wrapCommand(q.Question, barCols, barAskLines)
			for _, o := range q.Options {
				b.picks = append(b.picks, barPick{label: clip(o.Label, barCols), allow: true, answers: map[string]string{q.Question: o.Label}})
			}
		default:
			if len(p.Questions) == 1 {
				b.lines, _ = wrapCommand(p.Questions[0].Question, barCols, barAskLines)
			}
			b.picks = []barPick{open}
		}
		out = append(out, b)
	}
	return out
}

func (v *View) syncMenuBar() {
	if !v.native || v.s == nil {
		return
	}
	if !v.set.MenuBar {
		if v.barKey != "" {
			v.barKey = ""
			v.s.SetStatusItem(nil)
		}
		return
	}
	agents := []*Agent{v.hub.Dispatcher}
	snaps := []Snapshot{v.hub.Dispatcher.Snapshot()}
	for _, a := range v.order {
		if t := v.tiles[a]; t != nil {
			agents = append(agents, a)
			snaps = append(snaps, t.snap)
		}
	}
	sessions := barSessions(agents, snaps)
	key := fmt.Sprintf("%+v", sessions)
	if key == v.barKey {
		return
	}
	v.barKey = key
	var items []caution.MenuItem
	for _, b := range sessions {
		var sub []caution.MenuItem
		for _, l := range b.lines {
			sub = append(sub, caution.MenuItem{Title: l})
		}
		if len(sub) > 0 {
			sub = append(sub, caution.MenuItem{Sep: true})
		}
		for _, p := range b.picks {
			sub = append(sub, caution.MenuItem{Title: p.label, OnPick: v.barPicked(b, p)})
		}
		items = append(items, caution.MenuItem{Title: b.title, Items: sub})
	}
	if len(items) > 0 {
		items = append(items, caution.MenuItem{Sep: true})
	}
	items = append(items, caution.MenuItem{Title: "Open Switchboard", OnPick: v.s.ShowWindow})
	si := &caution.StatusItem{Image: menuBarIdle, Template: true, Items: items}
	if n := len(sessions); n > 0 {
		si.Image = menuBarWait
		si.Title = fmt.Sprint(n)
		si.Spans = []caution.StatusSpan{{Text: fmt.Sprint(n), Tone: "warn"}}
	}
	v.s.SetStatusItem(si)
}

func (v *View) barPicked(b barSession, p barPick) func() {
	if p.open {
		return func() {
			v.s.ShowWindow()
			v.openFocus(b.a)
		}
	}
	return func() { b.a.Answer(b.reqID, p.allow, false, p.answers) }
}
