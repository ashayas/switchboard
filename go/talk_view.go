package main

import (
	"fmt"
	"path"
	"slices"
	"strings"

	caution "github.com/nullentropy/caution"
)

func (f *focusView) discuss(file string, lines []diffLine) {
	v, a := f.v, f.a
	role := 1
	errL := caution.Label("").FontSize(12).Color("$stFail")
	text := caution.Textarea("").Rows(3).Placeholder("Anything to add (optional)")
	text.OnInput(func(string) { errL.SetText("") })
	pick := caution.Select(talkRoles, role).Tip("What the conversation does").OnSelect(func(i int) {
		role = i
		if talkRoles[i] == "Ask" {
			text.Placeholder("Your question")
		} else {
			text.Placeholder("Anything to add (optional)")
		}
	})
	ab := &About{}
	ab.New, ab.Old = spans(lines)
	where := path.Base(file) + aboutSpan(ab)
	v.showDialog(caution.Dialog("Discuss this change").CardSize(540, 300).Kids(
		caution.Label("Starts a read-only "+providerName(a.Snapshot().Meta.Provider)+" session about "+where+
			", with the change, its notes and the request behind it. It shows on the wall beside this session.").
			FontSize(13).Color("$inkDim").Wrap().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16)}),
		pick.W(160).Anchor(caution.A{Left: px(20), Top: px(78)}),
		text.Anchor(caution.A{Left: px(20), Right: px(20), Top: px(118), Bottom: px(70)}),
		errL.Anchor(caution.A{Left: px(20), Right: px(220), Bottom: px(28)}),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(20)}).Kids(
			caution.Button("Cancel").OnClick(v.closeDialog),
			caution.Button("Start").Primary().OnClick(func() {
				r, said := talkRoles[role], valueOf(text)
				if r == "Ask" && strings.TrimSpace(said) == "" {
					errL.SetText("Write the question to ask.")
					return
				}
				errL.SetText("Starting…")
				go func() {
					talk, err := v.hub.StartTalk(a, r, said, file, lines)
					v.s.Update(func() {
						if err != nil {
							errL.SetText(err.Error())
							return
						}
						v.closeDialog()
						v.select_(talk)
						v.openFocus(talk)
					})
				}()
			}),
		),
	))
}

func (f *focusView) openTalk(t *Agent) {
	f.v.select_(t)
	f.v.openFocus(t)
}

func (f *focusView) talkActions(file string, all []diffLine, lo, hi int) []rowAction {
	lines := all[lo : hi+1]
	acts := []rowAction{{"Discuss", func() { f.discuss(file, lines) }}}
	if ts := talksOn(f.v.hub, f.a, file, all, lo, hi); len(ts) > 0 {
		t := ts[len(ts)-1]
		acts = append(acts, rowAction{"Open " + t.Snapshot().Meta.About.Role, func() { f.openTalk(t) }})
	}
	return acts
}

func hunkAt(lines []diffLine, i int) []diffLine {
	end := i + 1
	for end < len(lines) && lines[end].kind != '@' {
		end++
	}
	return lines[i:end]
}

func (p *changesPane) hunkActions(i int) []rowAction {
	fi := p.find(p.sel)
	if fi < 0 {
		return nil
	}
	fd := p.c.files[fi]
	if i >= len(fd.lines) || fd.lines[i].kind != '@' {
		return nil
	}
	return p.f.talkActions(fd.path, fd.lines, i, i+len(hunkAt(fd.lines, i))-1)
}

func (p *changesPane) selected(lines []diffLine) {
	p.selBar.Clear()
	if len(lines) == 0 {
		p.selBar.W(0)
		return
	}
	label := fmt.Sprintf("Discuss %d selected lines", len(lines))
	if len(lines) == 1 {
		label = "Discuss the selected line"
	}
	file := p.sel
	p.selBar.W(textW(label, 13, false) + textW("Clear", 13, false) + 90).Kids(
		caution.HStack().Gap(8).Pad(8).Align("center").Anchor(fill()).Kids(
			caution.Button(label).Primary().OnClick(func() { p.f.discuss(file, lines) }),
			caution.Button("Clear").OnClick(func() { p.dv.clearSelection(); p.selected(nil) }),
		))
}

func (f *focusView) talkHeader(s Snapshot) []*caution.Node {
	about := s.Meta.About
	if about == nil {
		return nil
	}
	name := "the original session"
	orig := f.v.hub.agentByID(about.Session)
	if orig != nil {
		name = clip(orig.Snapshot().Meta.Title, 24)
	}
	send := caution.Button("Send to " + name).Tip("Send this conversation's last reply to the session that made the change").
		OnClick(func() {
			if err := f.v.hub.SendToOriginal(f.a); err != nil {
				f.say(err.Error())
				return
			}
			f.say("Sent to " + name + ".")
		})
	back := caution.Button("See the change").Tip(about.Path + aboutSpan(about) + " in " + name).OnClick(func() {
		if o := f.v.hub.agentByID(about.Session); o != nil {
			f.v.select_(o)
			f.v.showFocus(o)
			if f.v.focus != nil && f.v.focus.chg != nil {
				f.v.focus.chg.openAt(about.Path)
			}
			return
		}
		f.say("The session that made the change is gone.")
	})
	return []*caution.Node{
		caution.Label("Read-only").FontSize(12).Color("$inkFaint").W(labelW("Read-only", 12, 0)),
		back.W(textW("See the change", 13, false) + 28),
		send.W(textW("Send to "+name, 13, false) + 28),
	}
}

func (f *focusView) repoPath(file string) string {
	if c, ok := f.v.hub.changesOf(f.a); ok && c.top != "" {
		if ps := diffPaths(c.top, f.a.Snapshot().Meta.Cwd, file); len(ps) > 0 {
			return ps[0]
		}
	}
	return file
}

func inlineFileAt(ds []fileDiff, src int) int {
	at := 0
	for i, d := range ds {
		if len(ds) > 1 {
			at++
		}
		at += len(d.lines)
		if src < at {
			return i
		}
	}
	return len(ds) - 1
}

func (f *focusView) inlineTalks(e Entry, dv *diffView) *caution.Node {
	acts := []rowAction{{"Discuss", func() {
		sel := dv.selection()
		if len(sel) == 0 {
			d := e.Diff[0]
			f.discuss(f.repoPath(d.path), d.lines)
			return
		}
		lo := min(dv.sel[0], dv.sel[1])
		for lo < len(dv.refs) && dv.refs[lo].src < 0 {
			lo++
		}
		d := e.Diff[inlineFileAt(e.Diff, dv.refs[min(lo, len(dv.refs)-1)].src)]
		f.discuss(f.repoPath(d.path), sel)
	}}}
	es := f.a.Snapshot().Entries
	k := slices.IndexFunc(es, func(x Entry) bool { return len(x.Diff) > 0 && &x.Diff[0] == &e.Diff[0] })
	for _, d := range e.Diff {
		if k < 0 {
			break
		}
		if ts := talksOnEdit(f.v.hub, f.a, es, k, d); len(ts) > 0 {
			t := ts[len(ts)-1]
			acts = append(acts, rowAction{"Open " + t.Snapshot().Meta.About.Role, func() { f.openTalk(t) }})
			break
		}
	}
	row := caution.HStack().Gap(4)
	for _, a := range acts {
		run := a.run
		row.Add(caution.Panel().H(20).W(textW(a.label, 12, false)+8).Kids(
			caution.Label(a.label).FontSize(12).Color("$accent").Anchor(caution.A{Left: px(4), Right: px(4), CenterY: px(0)}),
			caution.Glass().HoverFill("$hover").Anchor(fill()).Tip(a.label+" this change").OnPick(func(_, _ float64, _ *caution.Node) { run() }),
		))
	}
	return row
}
