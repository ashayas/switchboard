package main

import (
	"bytes"
	"context"
	"encoding/json"
	"os"
	"path"
	"path/filepath"
	"strings"
	"time"

	"github.com/nullentropy/caution"
	"switchboard/host"
)

const (
	subKeep    = 200
	subBackLog = 256 << 10
	subSlide   = 220 * time.Millisecond
)

func subAgentFile(metas map[string][]byte, toolUseID string) string {
	for name, b := range metas {
		var m struct {
			ToolUseID string `json:"toolUseId"`
		}
		if json.Unmarshal(b, &m) == nil && m.ToolUseID == toolUseID {
			return strings.TrimSuffix(name, ".meta.json") + ".jsonl"
		}
	}
	return ""
}

type subTail struct {
	on, file string
	backlog  int64
	off      int64
	part     []byte
}

func (t *subTail) poll(ctx context.Context) (lines [][]byte, reset bool, err error) {
	h := hosts.get(t.on)
	st, err := h.Stat(ctx, t.file)
	if err != nil {
		return nil, false, err
	}
	if st.Size < t.off {
		t.off, t.part, reset = 0, nil, true
	}
	skip := false
	if t.off == 0 && t.backlog > 0 && st.Size > t.backlog {
		t.off, skip = st.Size-t.backlog, true
	}
	for t.off < st.Size {
		b, err := h.ReadAt(ctx, t.file, t.off, int(min(st.Size-t.off, 1<<20)))
		if err != nil || len(b) == 0 {
			return lines, reset, err
		}
		t.off += int64(len(b))
		b = append(t.part, b...)
		end := bytes.LastIndexByte(b, '\n')
		if end < 0 {
			t.part = b
			continue
		}
		t.part = append([]byte(nil), b[end+1:]...)
		got := bytes.Split(b[:end], []byte{'\n'})
		if skip {
			got, skip = got[1:], false
		}
		lines = append(lines, got...)
	}
	return lines, reset, nil
}

func subFind(h *Hub, m Meta, s Sub) string {
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	if h.demo {
		return demoSubTranscript(s)
	}
	conf := claudeConfigDir(h, m)
	if m.Host == "" {
		dir := filepath.Join(claudeProjectDirIn(conf, realPath(m.Cwd)), m.ID, "subagents")
		if s.Agent != "" {
			return filepath.Join(dir, "agent-"+s.Agent+".jsonl")
		}
		ents, _ := os.ReadDir(dir)
		metas := map[string][]byte{}
		for _, e := range ents {
			if strings.HasSuffix(e.Name(), ".meta.json") {
				metas[e.Name()], _ = os.ReadFile(filepath.Join(dir, e.Name()))
			}
		}
		if f := subAgentFile(metas, s.ID); f != "" {
			return filepath.Join(dir, f)
		}
		return ""
	}
	hh := hosts.get(m.Host)
	cwd, err := hh.RealPath(ctx, m.Cwd)
	if err != nil {
		cwd = path.Clean(m.Cwd)
	}
	dir := claudeProjectDirOn(conf, cwd) + "/" + m.ID + "/subagents"
	if s.Agent != "" {
		return dir + "/agent-" + s.Agent + ".jsonl"
	}
	out, _ := host.Output(ctx, hh, host.Cmd{Argv: []string{"sh", "-c", `grep -lF "\"toolUseId\":\"$1\"" "$2"/*.meta.json`, "sh", s.ID, dir}})
	if f, _, _ := strings.Cut(strings.TrimSpace(string(out)), "\n"); f != "" {
		return strings.TrimSuffix(f, ".meta.json") + ".jsonl"
	}
	return ""
}

func subsViewable(m Meta) bool {
	return m.Cloud == nil && (m.Provider == "" || m.Provider == "claude")
}

type subView struct {
	f      *focusView
	up     *subView
	sel    Sub
	node   *caution.Node
	sheet  *caution.Node
	stateL *caution.Node
	note   *caution.Node
	inner  *focusView
	shadow *Agent
	lines  *caution.Node
	rows   []*caution.Node
	part   *caution.Node
	tail   *subTail
	busy   bool
	done   bool
	after  int
}

func subKind(s Sub) string {
	if s.Kind == "agent" && !s.BG {
		return "Helper"
	}
	return map[string]string{"agent": "Agent", "command": "Command", "monitor": "Monitor"}[s.Kind]
}

func (v *View) openSubs(a *Agent, id string) {
	if v.focus == nil || v.focus.a != a {
		v.showFocus(a)
	}
	f := v.focus
	f.dropSubs()
	subs := a.Snapshot().Subs
	if !f.subsOK || len(subs) == 0 {
		return
	}
	s := subs[0]
	for _, x := range subs {
		if x.ID == id {
			s = x
		}
	}
	f.openSub(s)
}

func (f *focusView) openSub(s Sub) {
	root, up := f, (*subView)(nil)
	if f.host != nil {
		root, up = f.host.f, f.host
	}
	if root.subv != up {
		return
	}
	sv := &subView{f: root, up: up, sel: s}
	sv.build()
	root.subv = sv
	root.node.Add(sv.node)
	sv.tick()
}

func (sv *subView) parentName() string {
	if sv.up != nil {
		return sv.up.sel.Desc
	}
	return sv.f.a.Snapshot().Meta.Title
}

func (sv *subView) build() {
	f := sv.f
	s := sv.sel
	sv.stateL = caution.Label("").FontSize(12).Weight(550)
	kind := caution.Label(subKind(s)).FontSize(12).Weight(650).Color(map[bool]string{true: "$stBg", false: "$stWork"}[s.BG])
	title := caution.Label(s.Desc).FontSize(15).Weight(650).Clips()
	where := caution.Label("Inside " + sv.parentName()).FontSize(12).Color("$inkFaint").Clips()
	head := caution.VStack().Gap(3).Clips().Anchor(caution.A{Left: px(headLeft), Right: px(headEdge), CenterY: px(0)}).Kids(
		caution.HStack().Gap(headRowGap).Align("center").Kids(kind, title, sv.stateL), where)
	top := caution.Panel().Dock("top").H(56).Bg("$titlebar").Kids(
		caution.HStack().Gap(8).Align("center").Anchor(caution.A{Left: px(headEdge), CenterY: px(0)}).Kids(
			iconButton(icBack, "Back to "+clip(sv.parentName(), 40)+" (Esc)", sv.back)),
		head,
	)
	sv.note = caution.Label("").FontSize(12).Color("$inkFaint")
	var body *caution.Node
	if s.Kind == "agent" {
		m := f.a.Snapshot().Meta
		sv.shadow = &Agent{hub: f.v.hub, Meta: Meta{Provider: m.Provider, Host: m.Host, Cwd: m.Cwd}, toolIdx: map[string]int{}, State: Ended}
		sv.inner = &focusView{v: f.v, a: sv.shadow, host: sv, subsOK: true, state: -1, newAt: -1}
		sv.inner.feed = caution.VStack().Pad(28).Align("stretch")
		body = caution.VStack().Align("stretch").Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)}).Kids(
			sv.inner.feed, caution.HStack().Pad(28).Kids(sv.note))
	} else {
		w := f.inlineW() + 76
		sv.lines = caution.VStack().Gap(2).Align("stretch")
		sv.part = caution.Label("").FontSize(12).Mono().Color("$ink").Wrap().W(w)
		cmd := caution.Label(clip(s.Cmd, 600)).FontSize(12).Mono().Color("$inkDim").Wrap().W(w)
		body = caution.VStack().Pad(28).Gap(10).Align("stretch").Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)}).Kids(
			cmd, sv.lines, sv.part, sv.note)
	}
	foot := caution.Panel().Dock("bottom").H(56).Bg("$panel").Kids(
		caution.HStack().Gap(20).Align("center").Anchor(caution.A{Left: px(24), Right: px(24), CenterY: px(0)}).Kids(
			caution.Label("Viewing "+map[bool]string{true: "an ", false: "a "}[s.Kind == "agent" && s.BG]+strings.ToLower(subKind(s))+" of "+clip(sv.parentName(), 60)+". It does not take messages.").FontSize(13).Color("$inkDim"),
			caution.Panel().Fill(1),
			hints([][2]string{{"Esc", "back"}})))
	sv.sheet = caution.Panel().Bg("$bg").Anchor(fill()).SlideIn(subSlide).Kids(caution.DockPanel().Anchor(fill()).Kids(
		top,
		caution.Panel().Dock("top").H(1).Bg("$edgeSoft"),
		foot,
		caution.Panel().Dock("bottom").H(1).Bg("$edgeSoft"),
		caution.Scroll().StickBottom().NoFade().Kids(body),
	))
	sv.node = caution.Panel().Anchor(fill()).Clips().NoFade().Kids(sv.sheet)
}

func (sv *subView) live() bool {
	if sv.f.v.focus != sv.f {
		return false
	}
	for s := sv.f.subv; s != nil; s = s.up {
		if s == sv {
			return true
		}
	}
	return false
}

func (sv *subView) drop() {
	f := sv.f
	if f.subv != sv {
		return
	}
	f.subv = sv.up
	sv.node.Remove()
}

func (f *focusView) dropSubs() {
	for f.subv != nil {
		f.subv.drop()
	}
}

func (sv *subView) back() {
	f := sv.f
	if f.subv != sv {
		return
	}
	f.subv = sv.up
	sv.sheet.SlideOut(subSlide)
	f.v.later()(2*subSlide, sv.node.Remove)
}

func (sv *subView) running() bool {
	if sv.up == nil {
		for _, s := range sv.f.a.Snapshot().Subs {
			if s.ID == sv.sel.ID {
				if s.Agent != "" || s.Out != "" {
					sv.sel.Agent, sv.sel.Out = s.Agent, s.Out
				}
				if !s.Start.IsZero() {
					sv.sel.Start = s.Start
				}
				return true
			}
		}
		return false
	}
	if sv.up.done {
		return false
	}
	for _, e := range sv.up.shadow.Snapshot().Entries {
		if e.ID == sv.sel.ID {
			return e.BG || e.Detail == "" && e.Rev == 0
		}
	}
	return false
}

func (sv *subView) tick() {
	if !sv.live() {
		return
	}
	sv.done = sv.done || !sv.running()
	switch {
	case sv.done:
		sv.stateL.SetText("Finished").SetColor("$stReady")
		sv.after++
	case sv.sel.Start.IsZero():
		sv.stateL.SetText("Running").SetColor("$stWork")
	default:
		sv.stateL.SetText("Running " + elapsed(time.Since(sv.sel.Start))).SetColor("$stWork")
	}
	if !sv.busy && sv.after <= 2 {
		sv.busy = true
		go sv.read(sv.tail, sv.sel, sv.f.a.Snapshot().Meta)
	}
	sv.f.v.later()(time.Second, sv.tick)
}

func (sv *subView) read(t *subTail, s Sub, m Meta) {
	if t == nil {
		switch {
		case s.Kind == "agent":
			if f := subFind(sv.f.v.hub, m, s); f != "" {
				t = &subTail{on: m.Host, file: f}
			}
		case s.Out != "":
			t = &subTail{on: m.Host, file: s.Out, backlog: subBackLog}
		}
	}
	var lines [][]byte
	var reset bool
	var err error
	var part string
	if t != nil {
		ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
		lines, reset, err = t.poll(ctx)
		cancel()
		part = string(t.part)
		if sv.shadow != nil {
			sv.apply(lines, reset)
		}
	}
	sv.f.v.s.Update(func() {
		sv.busy = false
		if !sv.live() {
			return
		}
		sv.tail = t
		if sv.shadow != nil {
			sv.drawAgent(t, err)
			return
		}
		sv.drawLog(t, err, lines, reset, part)
	})
}

func (sv *subView) apply(lines [][]byte, reset bool) {
	a := sv.shadow
	a.mu.Lock()
	defer a.mu.Unlock()
	if reset {
		a.Entries, a.toolIdx, a.widgets = nil, map[string]int{}, nil
		a.cleared++
	}
	a.replaying = true
	for _, l := range lines {
		var m map[string]any
		if json.Unmarshal(l, &m) != nil {
			continue
		}
		n := len(a.Entries)
		claudeReplayLine(a, m)
		for i := n; i < len(a.Entries); i++ {
			if a.Entries[i].Kind == EntryUser {
				a.Entries[i].From = "parent"
			}
		}
	}
	a.replaying = false
	a.State, a.Activity = Ended, ""
}

func (sv *subView) drawAgent(t *subTail, err error) {
	snap := sv.shadow.Snapshot()
	sv.inner.syncFeed(snap)
	switch {
	case len(snap.Entries) > 0:
		sv.note.SetText("")
	case t == nil && sv.done:
		sv.note.SetText("Claude Code did not keep a transcript for this " + strings.ToLower(subKind(sv.sel)) + ".")
	case t == nil:
		sv.note.SetText("Waiting for its transcript to appear.")
	case err != nil:
		sv.note.SetText("Nothing written yet.")
	default:
		sv.note.SetText("No steps yet.")
	}
}

func (sv *subView) drawLog(t *subTail, err error, lines [][]byte, reset bool, part string) {
	if reset {
		sv.lines.Clear()
		sv.rows = nil
	}
	w := sv.f.inlineW() + 76
	for _, l := range lines {
		row := caution.Label(clip(strings.TrimRight(string(l), "\r"), 400)).FontSize(12).Mono().Color("$ink").Wrap().W(w).Selectable()
		sv.rows = append(sv.rows, row)
		sv.lines.Add(row)
	}
	for len(sv.rows) > subKeep {
		sv.rows[0].Remove()
		sv.rows = sv.rows[1:]
	}
	sv.part.SetText(clip(part, 400))
	switch {
	case t == nil:
		sv.note.SetText("Claude Code did not record an output file for this " + strings.ToLower(subKind(sv.sel)) + ".")
	case err != nil && len(sv.rows) == 0:
		sv.note.SetText("Nothing written yet.")
	case len(sv.rows) == 0 && part == "":
		sv.note.SetText("No output yet.")
	default:
		sv.note.SetText("")
	}
}
