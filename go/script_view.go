package main

import (
	"fmt"
	"path/filepath"
	"slices"
	"strings"

	caution "github.com/nullentropy/caution"

	"switchboard/platform"
)

func (v *View) bindScriptKeys() {
	if v.s == nil {
		return
	}
	for _, off := range v.scriptKeys {
		off()
	}
	v.scriptKeys = nil
	var taken []string
	for _, it := range v.hub.scripts.menu() {
		if it.kind != "key" {
			continue
		}
		combo := it.name
		if keyTaken(combo) {
			taken = append(taken, keyHint(combo))
			continue
		}
		v.scriptKeys = append(v.scriptKeys, v.s.OnKey(combo, func() {
			if v.tour == nil && !v.termOpen() && !v.browserOpen() {
				v.runScript("key", combo)
			}
		}))
	}
	if len(taken) > 0 {
		go v.hub.scripts.setProblem(strings.Join(taken, " and ") + " is already a Switchboard shortcut. Pick another key.")
	}
}

func (v *View) runScript(kind, name string, args ...string) {
	v.hub.scripts.runGesture(v, kind, name, args, v.target())
}

func splitArgs(names []string, text string) []string {
	out := make([]string, len(names))
	rest := strings.TrimSpace(text)
	for i := range names {
		if i == len(names)-1 {
			out[i] = rest
			break
		}
		word, more, _ := strings.Cut(rest, " ")
		out[i], rest = word, strings.TrimSpace(more)
	}
	return out
}

func (v *View) runCommandItem(it scriptItem, text string) {
	if len(it.args) == 0 {
		if t := strings.TrimSpace(text); t != "" {
			v.runScript("command", it.name, t)
			return
		}
		v.runScript("command", it.name)
		return
	}
	vals := splitArgs(it.args, text)
	if !slices.Contains(vals, "") {
		v.runScript("command", it.name, vals...)
		return
	}
	v.askCommandArgs(it, vals)
}

func (v *View) askCommandArgs(it scriptItem, vals []string) {
	fields := make([]*caution.Node, len(it.args))
	box := caution.VStack().Gap(10).Align("stretch").Anchor(caution.A{Left: px(20), Right: px(20), Top: px(12)})
	run := func() {
		got := make([]string, len(fields))
		for i, f := range fields {
			got[i] = strings.TrimSpace(valueOf(f))
		}
		v.closeDialog()
		v.runScript("command", it.name, got...)
	}
	for i, name := range it.args {
		fields[i] = caution.TextField(vals[i]).Placeholder(name)
		fields[i].OnSubmit(func(string) { run() })
		box.Add(caution.Label(name).FontSize(12).Color("$inkDim"))
		box.Add(fields[i])
	}
	title := "/" + it.name
	if it.label != "" {
		title = it.label
	}
	v.showDialog(caution.Dialog(title).CardSize(520, 120+float64(len(it.args))*64).Kids(
		box,
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(18)}).Kids(
			caution.Button("Cancel").OnClick(v.closeDialog),
			caution.Button("Run").Primary().OnClick(run)),
	))
	fields[slices.Index(vals, "")].Focus()
}

func (v *View) runScriptVerb(text string) bool {
	t := strings.TrimSpace(text)
	if !strings.HasPrefix(t, "/") {
		return false
	}
	word, rest, _ := strings.Cut(t[1:], " ")
	for _, it := range v.hub.scripts.menu() {
		if it.kind == "command" && it.name == word {
			v.runCommandItem(it, rest)
			return true
		}
	}
	return false
}

func keyHint(combo string) string {
	var b strings.Builder
	for _, p := range strings.Split(combo, "+") {
		switch p {
		case platform.ModKey:
			b.WriteString(platform.ModLabel)
		case "shift":
			b.WriteString(platform.ShiftLabel)
		default:
			if len(p) == 1 {
				p = strings.ToUpper(p)
			}
			b.WriteString(p)
		}
	}
	return b.String()
}

func (v *View) scriptPaletteItems() []paletteItem {
	sh := v.hub.scripts
	if sh == nil || sh.dir == "" {
		return nil
	}
	var items []paletteItem
	for _, it := range sh.menu() {
		it := it
		switch it.kind {
		case "command":
			label := "/" + it.name
			if it.label != "" {
				label = it.label
			}
			items = append(items, paletteItem{label, "/" + it.name, icSparkles, func() { v.runCommandItem(it, "") }, "Scripts"})
		case "key":
			items = append(items, paletteItem{it.label, keyHint(it.name), icKeys, func() { v.runScript("key", it.name) }, "Scripts"})
		}
	}
	items = append(items, paletteItem{"Reload scripts", "", icRetry, sh.turnOn, "Scripts"})
	items = append(items, paletteItem{"Try a line of script", "", icSparkles, v.openTryLine, "Scripts"})
	for _, r := range sh.repoInfos() {
		r := r
		items = append(items, paletteItem{"Review the script in " + r.label, "", icFolder, func() { v.reviewRepo(r) }, "Scripts"})
	}
	if len(sh.lastChanges()) > 0 {
		items = append(items, paletteItem{"Show script changes", "", icLayers, v.showScriptChanges, "Scripts"})
	}
	return items
}

func (v *View) drawBar() {
	if v.uiBar == nil {
		return
	}
	var notes []*caution.Node
	if v.uiNote != nil {
		notes = append(notes, v.uiNote)
	}
	if text := v.hub.scripts.banner(); text != "" {
		notes = append(notes, scriptNotice(text, v.hub.scripts.turnOn))
	}
	if pend := v.hub.scripts.notices(); len(pend) > 0 {
		r := pend[0]
		text := "T" + r.phrase[1:] + " has a script. It won't run until you allow it."
		if r.err != "" {
			text = "The script in " + r.phrase + " couldn't load. " + r.err
		}
		if n := len(pend) - 1; n > 0 {
			text += fmt.Sprintf(" %d more repositories have one.", n)
		}
		notes = append(notes, repoNotice(text, func() { v.reviewRepo(r) }, func() { v.hub.scripts.ignoreRepo(r.key, r.hash) }))
	}
	v.uiBar.Clear()
	if len(notes) == 0 {
		v.uiBar.H(0)
		return
	}
	v.uiBar.H(float64(len(notes))*34 + 6).Kids(
		caution.VStack().Gap(6).Align("stretch").Anchor(caution.A{Left: px(wallPad), Right: px(wallPad), CenterY: px(0)}).Kids(notes...))
}

func scriptNotice(text string, reload func()) *caution.Node {
	return caution.Panel().H(28).Bg("$panelAlt").Radius(6).Border("$stFail", 1).Tip(text).NoFade().Kids(
		caution.HStack().Gap(8).Align("center").Anchor(caution.A{Left: px(10), Right: px(4), CenterY: px(0)}).Kids(
			icon(icFail, 12, "$stFail"),
			caution.Label(text).FontSize(12).Color("$inkDim").Clips().Fill(1),
			caution.Button("Reload scripts").OnClick(reload),
		))
}

func (v *View) backFromDialog() (func(), string) {
	if v.settings != nil {
		return v.openSettings, "Back to Settings"
	}
	return v.closeDialog, "Close"
}

func (v *View) showOwnDialog(d *caution.Node, back func()) {
	v.showDialog(d)
	d.OnDismiss(back)
}

func (v *View) showScriptChanges() {
	back, backLabel := v.backFromDialog()
	list := caution.VStack().Gap(12).Align("stretch").Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)})
	list.Add(caution.Label("These edits came from outside Switchboard. If you didn't make them, undo them in the file.").
		FontSize(12).Color("$inkDim").Wrap())
	for _, c := range v.hub.scripts.lastChanges() {
		dv := newDiffView()
		dv.still()
		dv.measure = func() (float64, float64) { return 680, 1e6 }
		dv.grow = true
		dv.setLines(lineDiff(c.old, c.new, true), "")
		dv.node.H(dv.contentH()).Radius(6)
		list.Add(caution.Label(c.name).FontSize(13).Weight(600).Color("$ink"))
		list.Add(dv.node)
	}
	v.showOwnDialog(caution.Dialog("Script changes").CardSize(760, 560).Kids(
		caution.Scroll().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(12), Bottom: px(64)}).Kids(list),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(18)}).Kids(
			caution.Button(backLabel).Primary().OnClick(back)),
	), back)
}

func (v *View) showScriptAsk(d *Agent, p *Pending, code string) {
	answer := func(ok bool) {
		v.closeDialog()
		d.Answer(p.ReqID, ok, false, nil)
	}
	v.showDialog(caution.Dialog("The dispatcher wants to save a script").CardSize(760, 560).Kids(
		caution.VStack().Gap(10).Align("stretch").Anchor(caution.A{Left: px(20), Right: px(20), Top: px(12), Bottom: px(64)}).Kids(
			caution.Label(p.Summary).FontSize(13).Color("$inkDim").Wrap(),
			caution.Scroll().Fill(1).Kids(
				codeBlock(code))),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(18)}).Kids(
			caution.Button("Not now").OnClick(v.closeDialog),
			caution.Button("Deny").OnClick(func() { answer(false) }),
			caution.Button("Allow").Primary().OnClick(func() { answer(true) })),
	))
}

func (a *Agent) rewriteOf(text string) string {
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.rewrites[text]
}

func rewrittenMark(v *View, orig string) *caution.Node {
	label := "Changed by your script. Show the original"
	return caution.Panel().H(18).W(textW(label, 11, false)+4).Kids(
		caution.Label(label).FontSize(11).Color("$inkFaint").Anchor(caution.A{Left: px(0), CenterY: px(0)}),
		caution.Glass().HoverFill("$hover").Anchor(fill()).Tip(clip(orig, 300)).
			OnPick(func(_, _ float64, _ *caution.Node) { v.showText("The message before your script changed it", orig) }))
}

func (v *View) showText(title, text string) {
	v.showDialog(caution.Dialog(title).CardSize(640, 420).Kids(
		caution.Scroll().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(12), Bottom: px(64)}).Kids(
			caution.Label(text).FontSize(13).Color("$ink").Wrap().Selectable().Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)})),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(18)}).Kids(
			caution.Button("Close").Primary().OnClick(v.closeDialog)),
	))
}

func repoNotice(text string, review, later func()) *caution.Node {
	return caution.Panel().H(28).Bg("$panelAlt").Radius(6).Border("$stNeed", 1).Tip(text).NoFade().Kids(
		caution.HStack().Gap(8).Align("center").Anchor(caution.A{Left: px(10), Right: px(4), CenterY: px(0)}).Kids(
			icon(icFolder, 12, "$stNeed"),
			caution.Label(text).FontSize(12).Color("$inkDim").Clips().Fill(1),
			caution.Button("Not now").OnClick(later),
			caution.Button("Review").Primary().OnClick(review),
		))
}

func (v *View) reviewRepo(r repoInfo) {
	sh := v.hub.scripts
	back, backLabel := v.backFromDialog()
	note := "It only runs if you allow it, and only for sessions in this repository. If the file changes, you'll be asked again."
	if r.approved {
		note = "It's allowed and running. If the file changes, you'll be asked again."
	}
	if r.err != "" {
		note = "It couldn't load. " + r.err
	}
	buttons := []*caution.Node{caution.Button(backLabel).OnClick(back)}
	if r.approved {
		buttons = append(buttons, caution.Button("Turn off").OnClick(func() { sh.revokeRepo(r.key); back() }))
	} else {
		buttons = append(buttons, caution.Button("Allow").Primary().OnClick(func() { sh.approveRepo(r.key, r.hash); back() }))
	}
	v.showOwnDialog(caution.Dialog("Script in "+r.label).CardSize(760, 560).Kids(
		caution.VStack().Gap(10).Align("stretch").Anchor(caution.A{Left: px(20), Right: px(20), Top: px(12), Bottom: px(64)}).Kids(
			caution.Label(note).FontSize(12).Color("$inkDim").Wrap(),
			caution.Scroll().Fill(1).Kids(
				codeBlock(r.text))),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(18)}).Kids(buttons...),
	), back)
}

const tryLineHelp = "Run one line against your sessions and see the result."

const tryLineExample = "(count (sb/sessions))"

type tryLine struct {
	field, run, out *caution.Node
}

func (v *View) newTryLine() *tryLine {
	t := &tryLine{
		field: caution.TextField("").Placeholder(tryLineExample),
		out:   caution.Label("").FontSize(12).Mono().Color("$inkDim").Wrap().Selectable(),
	}
	target := v.target()
	run := func() {
		src := strings.TrimSpace(valueOf(t.field))
		if src == "" {
			src = tryLineExample
			t.field.SetValue(src)
		}
		t.out.SetText("Running…").SetColor("$inkDim")
		go func() {
			res, ok := v.hub.scripts.eval(src, v, target)
			v.s.Update(func() {
				if ok {
					t.out.SetText(res).SetColor("$ink")
				} else {
					t.out.SetText(res).SetColor("$stFail")
				}
			})
		}()
	}
	t.field.OnSubmit(func(string) { run() })
	t.run = caution.Button("Run").Primary().OnClick(run)
	return t
}

func (v *View) openTryLine() {
	back, backLabel := v.backFromDialog()
	t := v.newTryLine()
	v.showOwnDialog(caution.Dialog("Try a line of script").CardSize(640, 340).Kids(
		caution.VStack().Gap(10).Align("stretch").Anchor(caution.A{Left: px(20), Right: px(20), Top: px(12), Bottom: px(64)}).Kids(
			caution.Label(tryLineHelp).FontSize(12).Color("$inkDim").Wrap(),
			caution.HStack().Gap(8).Align("center").Kids(t.field.Fill(1), t.run),
			caution.Scroll().Fill(1).Kids(t.out.Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)}))),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(18)}).Kids(
			caution.Button(backLabel).OnClick(back)),
	), back)
	t.field.Focus()
}

func scriptsShape(v *View, set Settings) string {
	sh := v.hub.scripts
	var b strings.Builder
	b.WriteString(sh.banner())
	for _, it := range sh.menu() {
		b.WriteString(it.kind + it.name + it.where + ";")
	}
	for _, r := range sh.repoInfos() {
		fmt.Fprintf(&b, "%s%s%t%s;", r.key, r.hash, r.approved, r.err)
	}
	b.WriteString(strings.Join(set.ScriptsMuted, ","))
	return b.String()
}

func (p *settingsPane) scripts() {
	v := p.s.v
	sh := v.hub.scripts
	if sh == nil || sh.dir == "" {
		p.section("Scripts", "Scripts don't run in demo mode.")
		return
	}
	p.section("Your scripts", "Add your own shortcuts, commands and automations.")
	p.row("Add a script", "Ask the dispatcher to write one, or start a new file.", caution.HStack().Gap(6).Kids(
		caution.Button("Ask the dispatcher").Primary().OnClick(v.askForScript),
		caution.Button("New file").OnClick(v.newScriptFile)))
	infos := sh.regInfos()
	empty := sh.fileCount() == 0
	if empty {
		p.section("Starters", "")
		for _, st := range scriptStarters {
			st := st
			p.row(st.title, st.what, caution.Button("Add").OnClick(func() { v.addStarter(st) }))
		}
	}
	status := "Running. Changes apply when you save."
	switch {
	case sh.banner() != "":
		status = sh.banner()
	case len(infos) == 0:
		status = "Your scripts don't add anything yet."
	}
	if !empty || sh.banner() != "" {
		p.row("Status", status, caution.HStack().Gap(6).Kids(
			caution.Button("Open scripts folder").OnClick(func() { go func() { _ = platform.OpenFile(sh.dir) }() }),
			caution.Button("Reload").OnClick(sh.turnOn)))
	}
	if ch := sh.lastChanges(); len(ch) > 0 {
		p.row("Edited outside Switchboard", "Check that you expected this change.", caution.Button("Show change").OnClick(v.showScriptChanges))
	}
	if len(infos) > 0 {
		p.section("What your scripts add", "Untick one to pause it. Anything that fails three times in a row pauses until you reload.")
	}
	for _, r := range infos {
		r := r
		var desc []string
		if r.label != "" {
			desc = append(desc, strings.TrimSuffix(r.label, ".")+".")
		}
		ran := fmt.Sprintf("Ran %d times.", r.runs)
		switch r.runs {
		case 0:
			ran = "Hasn't run yet."
		case 1:
			ran = "Ran once."
		}
		desc = append(desc, fmt.Sprintf("%s, line %d. %s", r.file, r.line, ran))
		if r.off && !r.muted {
			desc = append(desc, "Paused after three failures.")
		}
		if r.lastErr != "" {
			desc = append(desc, "Last error: "+r.lastErr)
		}
		cb := caution.Checkbox("", !r.muted)
		cb.OnToggle(func(on bool) { sh.setMuted(r.key, !on) })
		p.row(r.what, strings.Join(desc, " "), cb)
	}
	repos := sh.repoInfos()
	p.section("Repository scripts", "A repository can include a "+repoScriptFile+" script. It only runs after you allow it.")
	if len(repos) == 0 {
		p.row("None yet", "", caution.Panel())
	}
	for _, r := range repos {
		r := r
		state, button := "Not allowed yet.", "Review"
		switch {
		case r.err != "":
			state = "Couldn't load. " + r.err
		case r.approved:
			state, button = "Allowed.", "View"
		}
		p.row(r.label, state, caution.Button(button).OnClick(func() { v.reviewRepo(r) }))
	}
	p.section("Try a line of script", tryLineHelp)
	t := v.newTryLine()
	p.body.Add(caution.Panel().H(1).Bg("$edgeSoft"))
	p.body.Add(caution.VStack().Pad(12).Gap(8).Align("stretch").Kids(
		caution.HStack().Gap(8).Align("center").Kids(t.field.Fill(1), t.run),
		t.out))
}

func codeBlock(text string) *caution.Node {
	box := caution.VStack().Gap(2).Align("stretch").Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)})
	for _, line := range strings.Split(strings.TrimRight(expandTabs(text), "\n"), "\n") {
		if line == "" {
			line = " "
		}
		box.Add(caution.Label(line).FontSize(12).Mono().Color("$ink").Wrap().Selectable())
	}
	return box
}

func (v *View) askForScript() {
	v.closeDialog()
	v.closeFocus()
	v.cmd.Focus()
	v.cmd.SetValueNow("Write a script that ")
	v.keepBarDraft()
}

func (v *View) newScriptFile() {
	sh := v.hub.scripts
	go func() {
		path, err := sh.createScript("hello", helloScript)
		if path != "" {
			if openErr := platform.OpenFile(path); openErr != nil {
				_ = platform.OpenFile(filepath.Dir(path))
				if err == nil {
					err = errString("No app opens .clj files, so the scripts folder is open instead.")
				}
			}
		}
		if err != nil {
			text := err.Error()
			v.s.Update(func() { v.toast(text) })
		}
	}()
}

func (v *View) addStarter(st scriptStarter) {
	sh := v.hub.scripts
	go func() {
		if _, err := sh.createScript(st.name, st.code); err != nil {
			text := err.Error()
			v.s.Update(func() { v.toast(text) })
		}
	}()
}
