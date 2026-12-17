package main

import (
	"fmt"
	"path"
	"reflect"
	"strings"

	caution "github.com/nullentropy/caution"

	"switchboard/platform"
)

const (
	changesListW   = 300.0
	changesTopH    = 56.0
	changesFileH   = 34.0
	changesListMax = 500
)

type changesPane struct {
	f                  *focusView
	chip, chipStat     *caution.Node
	node, sum, list    *caution.Node
	fileHead, diffArea *caution.Node
	msg                *caution.Node
	dv                 *diffView
	c                  changes
	have               bool
	sel, want          string
	rows               map[string]*caution.Node
	notesBtn, selBar   *caution.Node
	titles             *caution.Node
}

func newChangesPane(f *focusView) *changesPane {
	p := &changesPane{f: f}
	p.chipStat = caution.RichText().FontSize(11).W(0)
	p.chip = caution.Panel().H(28).W(0).Clips().Radius(7).Bg("$panelAlt").Border("$edgeSoft", 1)
	if f.a == f.v.hub.Dispatcher {
		return p
	}
	p.chip.Kids(
		caution.HStack().Gap(6).Align("center").Anchor(caution.A{Left: px(9), CenterY: px(0)}).Kids(
			icon(icBranch, 13, "$inkDim"),
			caution.Label(chipLabel).FontSize(12).Weight(550).Color("$inkDim"),
			p.chipStat,
		),
		caution.Glass().HoverFill("$hover").Anchor(fill()).
			Tip("What this session changed in its folder ("+platform.ShiftLabel+platform.ModLabel+"C)").
			OnPick(func(_, _ float64, _ *caution.Node) { p.toggle() }),
	)
	p.c, p.have = f.v.hub.changesOf(f.a)
	f.v.hub.ensureChanges(f.a)
	p.drawChip()
	return p
}

const chipLabel = "Changes"

func (p *changesPane) drawChip() {
	if p.f.a == p.f.v.hub.Dispatcher || !p.have || p.c.err != "" {
		return
	}
	if p.c.noGit || len(p.c.files) == 0 {
		p.chip.W(0)
		p.f.fitHead()
		return
	}
	var spans []caution.Span
	statW := 0.0
	if p.c.added > 0 || p.c.deleted > 0 {
		spans = append(statSpans(p.c.added, p.c.deleted), noteSpans(len(p.c.notes))...)
		statW = textW(diffStat(p.c.added, p.c.deleted), 11, true) + noteSpansW(len(p.c.notes), 11) + 8
	}
	p.chipStat.SetSpans(spans...).W(statW)
	p.chip.W(textW(chipLabel, 12, false) + 40 + statW)
	p.f.fitHead()
}

func statSpans(added, deleted int) []caution.Span {
	return []caution.Span{
		{Text: fmt.Sprintf("+%d", added), Mono: true, Color: "$diffAdd"},
		{Text: fmt.Sprintf(" −%d", deleted), Mono: true, Color: "$diffDel"},
	}
}

func (p *changesPane) isOpen() bool { return p.node != nil && p.node.Parent() != nil }

func (p *changesPane) toggle() {
	if p.f.a == p.f.v.hub.Dispatcher {
		return
	}
	if p.isOpen() {
		p.close()
		return
	}
	p.open()
}

func (p *changesPane) openAt(path string) {
	p.want = path
	if p.isOpen() {
		p.render()
		return
	}
	p.open()
}

func (p *changesPane) close() {
	p.want = ""
	if p.node != nil {
		p.node.Remove()
	}
}

func (p *changesPane) open() {
	f := p.f
	if p.node == nil {
		p.build()
	}
	f.term.close()
	f.node.Add(p.node)
	p.c, p.have = f.v.hub.changesOf(f.a)
	p.render()
	f.v.hub.refreshChanges(f.a)
}

func (p *changesPane) build() {
	f := p.f
	p.notesBtn = caution.Panel().H(28).W(0)
	p.sum = caution.Label("").FontSize(12).Color("$inkFaint")
	p.titles = caution.VStack().Gap(3).Clips().Anchor(caution.A{Left: px(58), Right: px(160), CenterY: px(0)}).Kids(
		caution.Label("Changes · "+clip(f.a.Snapshot().Meta.Title, 40)).FontSize(15).Weight(650),
		p.sum,
	)
	top := caution.Panel().Dock("top").H(changesTopH).Bg("$titlebar").Kids(
		caution.HStack().Gap(8).Align("center").Anchor(caution.A{Left: px(14), CenterY: px(0)}).Kids(
			iconButton(icBack, "Back to the conversation (Esc)", p.close)),
		p.titles,
		caution.HStack().Gap(8).Align("center").Anchor(caution.A{Right: px(14), CenterY: px(0)}).Kids(
			p.notesBtn,
			p.stageBtn(),
			iconButton(icRetry, "Check again", func() { f.v.hub.refreshChanges(f.a) })),
	)
	p.list = caution.VStack().Gap(1).Pad(6).Align("stretch").Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)})
	p.fileHead = caution.Panel().Dock("top").H(changesFileH).Bg("$panel")
	p.dv = newDiffView()
	p.dv.measure = p.diffSize
	p.dv.onDismiss = f.dismissNote
	p.dv.onLink = f.v.openLink
	p.dv.onTick = func(id string) { p.goToNote(noteRef{p.sel, id}) }
	p.dv.actions = p.hunkActions
	p.dv.onSelect = p.selected
	p.selBar = caution.Panel().H(48).W(0).Radius(8).Bg("$panel").Border("$edgeSoft", 1).
		Anchor(caution.A{Right: px(18), Bottom: px(16)})
	p.msg = caution.Label("").FontSize(13).Color("$inkDim").Wrap().
		Anchor(caution.A{Left: px(28), Right: px(28), Top: px(28)})
	p.diffArea = caution.Panel().Bg("$codeBg")
	right := caution.DockPanel().Kids(p.fileHead, caution.Panel().Dock("top").H(1).Bg("$edgeSoft"), p.diffArea)
	p.node = caution.Panel().Bg("$bg").Anchor(fill()).Kids(
		caution.DockPanel().Anchor(fill()).Kids(
			top,
			caution.Panel().Dock("top").H(1).Bg("$edgeSoft"),
			caution.Panel().Dock("left").W(changesListW).Bg("$panelAlt").Kids(
				caution.Scroll().NoFade().Anchor(fill()).Kids(p.list)),
			caution.Panel().Dock("left").W(1).Bg("$edgeSoft"),
			right,
		),
	)
}

func (p *changesPane) stageBtn() *caution.Node {
	if !canStage(p.f.a.Snapshot().Meta) {
		return caution.Panel().W(0).H(0)
	}
	return iconButton(icPlus, "Stage this session's changes. Other sessions' changes in the same files stay unstaged.", func() { p.f.v.stageSession(p.f.a) })
}

func (p *changesPane) diffSize() (float64, float64) {
	v := p.f.v
	w, h := v.s.Viewport()
	head, _ := v.header.Prop("height").(float64)
	bar, _ := v.uiBar.Prop("height").(float64)
	return w - sidebarWidth(float64(v.set.SidebarW)) - changesListW - 2,
		h - head - bar - 1 - changesTopH - 1 - changesFileH - 1
}

func (p *changesPane) show(c changes) {
	if p.have && sameChanges(p.c, c) {
		return
	}
	p.c, p.have = c, true
	p.drawChip()
	if p.isOpen() {
		p.render()
	}
}

func (p *changesPane) render() {
	c := p.c
	p.drawNotesButton()
	p.list.Clear()
	p.rows = map[string]*caution.Node{}
	p.fileHead.Clear()
	p.fileHead.H(0)
	switch {
	case !p.have:
		p.sum.SetText("Reading the folder…")
		p.message("")
		return
	case c.noGit:
		p.sum.SetText("Not a git repository")
		p.message("This folder is not in a git repository, so Switchboard can't track what the session changed here.")
		return
	case c.err != "":
		p.sum.SetText("Couldn't read the changes")
		p.message(c.err)
		return
	case len(c.files) == 0:
		p.sum.SetText("Since the session started")
		p.message("No changes in this folder since the session started.")
		return
	}
	files := "files"
	if len(c.files) == 1 {
		files = "file"
	}
	sum := fmt.Sprintf("Since the session started · %d %s · %s", len(c.files), files, diffStat(c.added, c.deleted))
	if c.stale {
		sum += " · as of before " + c.on + " went offline"
	}
	p.sum.SetText(sum)
	for i, fd := range c.files {
		if i == changesListMax {
			p.list.Add(caution.Label(fmt.Sprintf("%d more files", len(c.files)-changesListMax)).FontSize(12).Color("$inkFaint"))
			break
		}
		p.list.Add(p.fileRow(fd))
	}
	if i := p.findTail(p.want); i >= 0 {
		p.sel, p.want = c.files[i].path, ""
	}
	sel := p.sel
	if p.find(sel) < 0 {
		sel = c.files[0].path
	}
	p.pick(sel)
}

func (p *changesPane) step(d int) {
	i, n := p.find(p.sel), min(len(p.c.files), changesListMax)
	next := min(max(i+d, 0), n-1)
	if i < 0 || next == i {
		return
	}
	p.pick(p.c.files[next].path)
	p.rows[p.sel].Reveal()
}

func (p *changesPane) find(path string) int {
	for i, fd := range p.c.files {
		if fd.path == path {
			return i
		}
	}
	return -1
}

func (p *changesPane) findTail(abs string) int {
	if abs == "" {
		return -1
	}
	for i, fd := range p.c.files {
		if abs == fd.path || strings.HasSuffix(abs, "/"+fd.path) {
			return i
		}
	}
	return -1
}

func statusInfo(s byte) (string, string) {
	switch s {
	case 'A':
		return "Added", "$diffAdd"
	case 'D':
		return "Deleted", "$diffDel"
	case 'R':
		return "Renamed", "$stNeed"
	}
	return "Modified", "$accent"
}

func (p *changesPane) fileRow(fd fileDiff) *caution.Node {
	word, tok := statusInfo(fd.status)
	dir, base := path.Split(fd.path)
	statW := p.statWidth(fd)
	notes := notesIn(p.c.notes, fd.path)
	right := 8.0
	if notes > 0 {
		right += noteBadgeW(notes) + 6
	}
	row := caution.Panel().H(30).Radius(6).Tip(fd.path).Kids(
		caution.Label(word[:1]).FontSize(11).Weight(700).Mono().Color(tok).Anchor(caution.A{Left: px(8), CenterY: px(0)}),
		caution.HStack().Gap(6).Align("center").Clips().Anchor(caution.A{Left: px(26), Right: px(right + statW + 6), CenterY: px(0)}).Kids(
			caution.Label(base).FontSize(12).Weight(600),
			caution.Label(dir).FontSize(11).Color("$inkFaint").Clips().Fill(1),
		),
		p.statNode(fd).Anchor(caution.A{Right: px(right), CenterY: px(0)}).W(statW),
		caution.Glass().HoverFill("$hover").Anchor(fill()).OnPick(func(_, _ float64, _ *caution.Node) { p.pick(fd.path) }),
		p.noteBadge(fd.path, notes).Anchor(caution.A{Right: px(8), CenterY: px(0)}),
	)
	p.rows[fd.path] = row
	return row
}

func fileFlag(fd fileDiff) string {
	base := path.Base(fd.path)
	switch {
	case generatedNames[base], strings.HasPrefix(fd.path, "vendor/"), strings.Contains(fd.path, "/vendor/"),
		strings.Contains(fd.path, "node_modules/"), strings.HasSuffix(base, ".pb.go"), strings.HasSuffix(base, "_gen.go"),
		strings.HasSuffix(base, ".gen.go"), strings.HasSuffix(base, ".min.js"), strings.HasSuffix(base, ".min.css"),
		strings.HasSuffix(base, ".snap"):
		return "generated"
	case fd.tooLarge, fd.added+fd.deleted >= largeChange:
		return "large change"
	}
	return ""
}

const largeChange = 1000

var generatedNames = map[string]bool{
	"go.sum": true, "package-lock.json": true, "yarn.lock": true, "pnpm-lock.yaml": true, "Cargo.lock": true,
	"poetry.lock": true, "Gemfile.lock": true, "composer.lock": true, "uv.lock": true, "bun.lockb": true,
}

func flagSpans(fd fileDiff) []caution.Span {
	if f := fileFlag(fd); f != "" {
		return []caution.Span{{Text: f, Color: "$stNeed"}, {Text: "  "}}
	}
	return nil
}

func (p *changesPane) statWidth(fd fileDiff) float64 {
	n := 0.0
	if f := fileFlag(fd); f != "" {
		n += textW(f+"  ", 11, false)
	}
	if fd.binary {
		return textW("binary", 11, true) + n + 4
	}
	return textW(diffStat(fd.added, fd.deleted), 11, true) + n + 4
}

func (p *changesPane) statNode(fd fileDiff) *caution.Node {
	stat := statSpans(fd.added, fd.deleted)
	if fd.binary {
		stat = []caution.Span{{Text: "binary", Mono: true, Color: "$inkFaint"}}
	}
	return caution.RichText(append(flagSpans(fd), stat...)...).FontSize(11)
}

func (p *changesPane) pick(path string) {
	i := p.find(path)
	if i < 0 {
		return
	}
	if old := p.rows[p.sel]; old != nil {
		old.Bg("")
	}
	same, top, focus := p.sel == path && p.dv.node.Parent() != nil, p.dv.top, p.dv.focus
	p.sel = path
	if row := p.rows[path]; row != nil {
		row.Bg("$control")
	}
	fd := p.c.files[i]
	word, tok := statusInfo(fd.status)
	title := fd.path
	if fd.status == 'R' && fd.oldPath != "" {
		title = fd.oldPath + " → " + fd.path
	}
	p.fileHead.Clear()
	p.fileHead.H(changesFileH).Kids(
		caution.HStack().Gap(10).Align("center").Anchor(caution.A{Left: px(14), Right: px(14), CenterY: px(0)}).Kids(
			caution.Label(word).FontSize(11).Weight(650).Color(tok),
			caution.Label(title).FontSize(12).Mono().Clips().Fill(1),
			p.statNode(fd).W(p.statWidth(fd)),
			p.noteBadge(fd.path, notesIn(p.c.notes, fd.path)),
		),
	)
	switch {
	case fd.binary:
		p.message("Binary file, not shown.")
	case fd.tooLarge:
		p.message("This diff is too large to show here. Open the file in your editor.")
	case len(fd.lines) == 0 && fd.status == 'R':
		p.message("Renamed without changes.")
	case len(fd.lines) == 0:
		p.message("No line changes. Only the file's mode changed, or it is empty.")
	default:
		foot := ""
		if fd.more > 0 {
			foot = fmt.Sprintf("%d more lines not shown. Open the file in your editor to see the rest.", fd.more)
		}
		p.diffArea.Clear()
		p.diffArea.Kids(p.dv.node.Anchor(fill()), p.selBar)
		p.selected(nil)
		p.dv.setLines(fd.lines, foot)
		p.dv.setNotes(p.spots(fd))
		if same {
			p.dv.top, p.dv.focus = top, focus
			p.dv.bind()
		}
	}
	p.drawNotesButton()
}

func (p *changesPane) message(text string) {
	p.diffArea.Clear()
	if text != "" {
		p.diffArea.Add(p.msg.SetText(text))
	}
}

func changeTag() *caution.Node {
	return caution.RichText().FontSize(11).W(0)
}

func (t *tile) showChanges(c changes, ok bool) {
	if !ok || c.noGit || c.err != "" || c.added+c.deleted == 0 {
		t.diff.SetSpans().W(0)
		return
	}
	t.diff.SetSpans(statSpans(c.added, c.deleted)...).W(textW(diffStat(c.added, c.deleted), 11, true) + 4)
}

func sameChanges(a, b changes) bool {
	a.took, b.took = 0, 0
	return reflect.DeepEqual(a, b)
}

func (v *View) changesReady(a *Agent) {
	c, ok := v.hub.changesOf(a)
	if !ok {
		return
	}
	if t := v.tiles[a]; t != nil {
		t.showChanges(c, ok)
	}
	if v.focus != nil && v.focus.a == a && v.focus.chg != nil {
		v.focus.chg.show(c)
		v.focus.refreshInline()
	}
}

func (v *View) toggleChanges() {
	if v.focus == nil {
		a := v.target()
		if a == nil || a == v.hub.Dispatcher {
			return
		}
		v.select_(a)
		v.showFocus(a)
	}
	if v.focus != nil && v.focus.chg != nil {
		v.focus.chg.toggle()
	}
}
