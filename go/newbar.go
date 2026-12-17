package main

import (
	"fmt"
	"math"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"unicode/utf8"

	caution "github.com/nullentropy/caution"
	"github.com/nullentropy/caution/terminal/gfx"

	"switchboard/platform"
)

const (
	barW      = 680.0
	barTop    = 96.0
	barRowH   = 32.0
	barHeadH  = 28.0
	barFootH  = 44.0
	barErrH   = 24.0
	barMaxRow = 8
	barMenuW  = 380.0
)

type barLayer int

const (
	barBase barLayer = iota
	barChoice
)

type barItem struct {
	glyph, label, detail, value string
	detailColor                 string
	checked, folder, head       bool
	run                         func()
}

type newBar struct {
	v   *View
	set Settings

	d, wrap, top, divider, list, foot, chips, errL, startBtn, prompt, field *caution.Node
	menu, menuList, menuScroll                                              *caution.Node
	topKey, listKey, menuKey, chipKey, menuAt                               string
	chipX                                                                   map[string]float64

	on, account, provider, model, effort, mode, base, goal, folder string
	wt, starting, forceFolders, errShown                           bool

	recent     []string
	hostNames  []string
	hostLabels []string
	agents     []string
	agentNote  string
	models     []string
	efforts    []string
	accNames   []string
	accLabels  []string
	accPick    int
	baseVals   []string
	baseLabels []string

	layer    barLayer
	lastHead string
	choice   string
	editing  string
	items    []barItem
	rows     []*caution.Node
	hi       int
	rowsN    int
	bodyH    float64
	bodyW    float64
	busy     busyCheck
	basesChk busyCheck
}

func promptRows(text string, cols int) int {
	if cols < 1 {
		cols = 1
	}
	n := 0
	for _, line := range strings.Split(text, "\n") {
		n += max(1, (utf8.RuneCountInString(line)+cols-1)/cols)
	}
	return min(max(n, 1), barMaxRow)
}

func (v *View) openNew() {
	set := v.hub.Settings()
	b := &newBar{v: v, set: set}
	v.bar = b
	here := ""
	if v.focus != nil {
		if m := v.focus.a.Snapshot().Meta; m.Host == "" {
			here = sessionFolder(m)
		}
	}
	b.recent = v.hub.recentFolders(here)
	if len(b.recent) > 0 {
		b.folder = b.recent[0]
	} else {
		b.folder, _ = os.UserHomeDir()
	}
	b.model, b.effort, b.mode, b.provider = set.Model, set.Effort, set.Mode, set.Provider
	if b.mode == "" {
		b.mode = "default"
	}
	b.hostNames, b.hostLabels = v.hub.newSessionHosts()
	b.wt, _ = v.hub.wantsWorktree("", expandHome(b.folder))

	b.prompt = caution.Textarea("").Placeholder("What should it do? The first line names the session").Rows(1).EnterSends().FontSize(14)
	b.prompt.OnInput(func(s string) { b.typed(s) })
	b.prompt.OnSubmit(func(string) { b.enter() })
	b.prompt.OnNav(b.nav).OnDismiss(b.back)
	b.errL = caution.Label("").FontSize(12).Color("$stFail").SingleLine()
	b.startBtn = caution.Button("Start").Primary().W(92).Tip("Enter starts. Shift+Enter adds a line to the prompt").OnClick(b.start)
	b.top = caution.Panel().Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)})
	b.list = caution.VStack().Gap(0).Align("stretch").NoFade().Anchor(caution.A{Left: px(6), Right: px(6), Top: px(0)})
	b.chips = caution.HStack().Gap(6).Align("center")
	b.foot = caution.Panel().H(barFootH).Bg("$panelAlt").Kids(
		b.chips.Anchor(caution.A{Left: px(12), CenterY: px(0)}),
		b.startBtn.Anchor(caution.A{Right: px(10), CenterY: px(0)}),
	)
	b.divider = caution.Panel().H(1).Bg("$edgeSoft").Anchor(caution.A{Left: px(0), Right: px(0), Bottom: px(0)})
	b.newMenu()
	b.d = caution.Dialog("")
	b.wrap = caution.Panel().Anchor(fill()).Kids(b.d)

	b.pickModel()
	b.loadAgents()
	b.fillAccounts()
	b.loadBases(expandHome(strings.TrimSpace(b.folder)))
	b.render()
	b.place(func() {
		v.showDialog(b.wrap)
		v.blurBehind(b.wrap)
		b.d.OnDismiss(b.dismiss)
		b.prompt.Focus()
	})
}

func (b *newBar) newMenu() {
	b.menuList = caution.VStack().Gap(0).Align("stretch").NoFade().W(barMenuW - 10)
	b.menuScroll = caution.Scroll().NoFade().Anchor(caution.A{Left: px(4), Right: px(4), Top: px(2), Bottom: px(2)}).Kids(b.menuList)
	b.menu = caution.Dialog("")
	b.menu.SetKids(b.menuScroll)
	b.menu.OnDismiss(b.dismiss)
	b.menuKey = ""
}

func (b *newBar) open() bool { return b.v.bar == b && b.v.dialog == b.wrap }

func (b *newBar) dismiss() {
	if b.layer != barBase {
		b.closeMenu()
		return
	}
	b.v.closeDialog()
}

func (b *newBar) promptEmpty() bool { return strings.TrimSpace(valueOf(b.prompt)) == "" }

func (b *newBar) typed(s string) {
	if strings.TrimSpace(s) != "" {
		b.forceFolders = false
	}
	if b.errShown && !b.starting {
		b.errShown = false
		b.errL.SetText("")
	}
	b.render()
}

func (b *newBar) folderName() string {
	f := strings.TrimSpace(b.folder)
	if f == "" {
		return "Choose folder"
	}
	return filepath.Base(strings.TrimRight(f, "/"))
}

func (b *newBar) folderPath(p string) string {
	if b.on == cloudHost {
		return shortPath(p)
	}
	return shortPathOn(b.on, p)
}

func (b *newBar) showFolders() bool {
	return b.layer == barBase && b.editing == "" && (b.forceFolders || b.promptEmpty())
}

func (b *newBar) folderItems() []barItem {
	list := slices.Clone(b.recent)
	if f := strings.TrimSpace(b.folder); f != "" && !slices.Contains(list, f) {
		list = append([]string{f}, list...)
	}
	var out []barItem
	for _, p := range list {
		p := p
		out = append(out, barItem{glyph: icFolder, label: filepath.Base(strings.TrimRight(p, "/")), detail: b.folderPath(p), folder: true, value: p,
			run: b.start})
	}
	out = append(out, barItem{glyph: icPlus, label: "Other folder…", run: func() { b.edit("path") }})
	if platform.HasFileDialog && b.on == "" {
		out = append(out, barItem{glyph: icSearch, label: "Browse…", run: b.browse})
	}
	return out
}

func (b *newBar) choiceItems() []barItem {
	var out []barItem
	pick := func(label string, on bool, fn func()) {
		out = append(out, barItem{label: label, checked: on, run: func() { fn(); b.closeMenu() }})
	}
	section := func(title string) { out = append(out, barItem{label: title, head: true}) }
	switch b.choice {
	case "agent":
		for _, p := range b.agents {
			p := p
			pick(providerName(p), p == b.provider, func() {
				if p != b.provider {
					b.model = ""
				}
				b.provider = p
				b.pickModel()
				b.fillAccounts()
			})
		}
	case "model":
		for i, m := range append([]string{"Default"}, b.models...) {
			m, i := m, i
			pick(m, (i == 0 && b.model == "") || (i > 0 && m == b.model), func() {
				b.model = ""
				if i > 0 {
					b.model = m
				}
				b.pickEffort()
			})
		}
		if b.efforts == nil {
			break
		}
		section("Effort")
		for i, e := range append([]string{"Default"}, b.efforts...) {
			e, i := e, i
			pick(e, (i == 0 && b.effort == "") || (i > 0 && e == b.effort), func() {
				b.effort = ""
				if i > 0 {
					b.effort = e
				}
			})
		}
	case "mode":
		for i, m := range modes {
			m := m
			pick(modeLabels[i], m == b.mode, func() { b.mode = m })
			out[i].detail, out[i].detailColor = modeHelp[i], "$inkFaint"
			if m == "bypassPermissions" {
				out[i].detail, out[i].detailColor = modeHelp[i]+" "+bypassWarning, "$stFail"
			}
		}
	case "worktree":
		pick("Same folder", !b.wt, func() { b.wt = false })
		pick("New worktree on a new branch", b.wt, func() { b.wt = true })
		if !b.wt || len(b.baseVals) == 0 {
			break
		}
		section("Base")
		for i, l := range b.baseLabels {
			val := b.baseVals[i]
			pick(l, val == b.base, func() { b.base = val })
		}
	case "host":
		if len(b.hostNames) > 1 {
			for i, l := range b.hostLabels {
				name := b.hostNames[i]
				pick(l, name == b.on, func() { b.setHost(name) })
			}
			if len(b.accNames) < 2 {
				break
			}
			section("Account")
		}
		for i, l := range b.accLabels {
			i := i
			pick(l, i == b.accPick, func() {
				b.accPick, b.account = i, ""
				if i > 0 {
					b.account = b.accNames[i]
				}
			})
		}
	}
	return out
}

func (b *newBar) choiceTitle() string {
	if b.choice == "host" && len(b.hostNames) < 2 {
		return "Account"
	}
	return map[string]string{"agent": "Agent", "model": "Model", "mode": "Permissions", "worktree": "Worktree", "host": "Host"}[b.choice]
}

func (b *newBar) currentItems() ([]barItem, string) {
	switch {
	case b.layer == barChoice:
		return b.choiceItems(), b.choiceTitle()
	case b.showFolders():
		return b.folderItems(), "Recent folders"
	}
	return nil, ""
}

func (b *newBar) folderIndex(items []barItem) int {
	for i, it := range items {
		if it.folder && it.value == b.folder {
			return i
		}
	}
	return 0
}

func (b *newBar) render() {
	if b.v.bar != nil && b.v.bar != b {
		return
	}
	items, head := b.currentItems()
	if b.showFolders() && (head != b.lastHead || b.hi >= len(items) || items[b.hi].folder) {
		b.hi = b.folderIndex(items)
	}
	b.lastHead = head
	b.hi = min(max(b.hi, 0), max(len(items)-1, 0))
	b.items = items
	b.prompt.NavKeys(len(items) > 0)
	b.renderTop()
	b.renderChips()
	if b.layer == barBase {
		b.rows = b.renderRows(b.list, items, head, barW-12, &b.listKey)
		b.renderRows(b.menuList, nil, "", 0, &b.menuKey)
	} else {
		b.renderRows(b.list, nil, "", 0, &b.listKey)
		b.rows = b.renderRows(b.menuList, items, head, barMenuW-8, &b.menuKey)
	}
	b.size()
}

func (b *newBar) slotW() float64 {
	w := chipW(b.folderName())
	for _, it := range b.folderItems() {
		if it.folder {
			w = max(w, chipW(it.label))
		}
	}
	return min(w, 220)
}

func (b *newBar) renderTop() {
	in := b.prompt
	if b.editing != "" {
		in = b.field
	}
	rows := 1
	slot := b.slotW()
	if b.editing == "" {
		rows = promptRows(valueOf(b.prompt), int((barW-slot-40)/(14*0.52)))
	}
	b.rowsN = rows
	key := fmt.Sprint(b.folderName(), b.editing, rows, slot)
	if key == b.topKey {
		return
	}
	b.topKey = key
	inH := 34 + float64(rows-1)*20
	b.prompt.Rows(rows)
	in.H(inH)
	chip := barChip(icFolder, b.folderName(), true, 24, b.toggleFolders)
	chip.W(min(chipW(b.folderName()), slot))
	b.top.H(inH+20).SetKids(
		chip.Anchor(caution.A{Left: px(14), Top: px(15)}),
		in.Anchor(caution.A{Left: px(slot + 26), Right: px(14), Top: px(10)}),
		b.divider,
	)
}

func (b *newBar) renderRows(into *caution.Node, items []barItem, head string, w float64, memo *string) []*caution.Node {
	var k strings.Builder
	fmt.Fprint(&k, head, b.hi, b.layer, w)
	for _, it := range items {
		fmt.Fprint(&k, "|", it.label, it.value, it.detail, it.checked)
	}
	if k.String() == *memo {
		return b.rows
	}
	*memo = k.String()
	into.Clear()
	if len(items) == 0 {
		return nil
	}
	hd := caution.Panel().H(barHeadH).NoFade().Kids(
		caution.Label(strings.ToUpper(head)).FontSize(10).Weight(650).Color("$inkFaint").Anchor(caution.A{Left: px(12), Bottom: px(6)}))
	if b.layer != barBase {
		hd.Add(caution.HStack().Gap(5).Align("center").Anchor(caution.A{Right: px(10), Bottom: px(4)}).Kids(
			kbd("esc"), caution.Label("close").FontSize(11).Color("$inkFaint")))
	}
	into.Add(hd)
	var rows []*caution.Node
	for i, it := range items {
		i, it := i, it
		if it.head {
			into.Add(caution.Panel().H(barHeadH).NoFade().Kids(
				caution.Panel().H(1).Bg("$edgeSoft").Anchor(caution.A{Left: px(8), Right: px(8), Top: px(4)}),
				caution.Label(strings.ToUpper(it.label)).FontSize(10).Weight(650).Color("$inkFaint").Anchor(caution.A{Left: px(12), Bottom: px(6)})))
			rows = append(rows, nil)
			continue
		}
		row := caution.Panel().H(itemH(it, w)).Radius(6).NoFade()
		if i == b.hi {
			row.Bg("$control").Kids(caution.Panel().W(2).Bg("$accent").Radius(1).Anchor(caution.A{Left: px(0), Top: px(7), Bottom: px(7)}))
		}
		line := caution.HStack().Gap(10).Align("center").Anchor(caution.A{Left: px(12), Right: px(12), Top: px(0), Bottom: px(0)})
		switch {
		case b.layer == barChoice:
			mark := caution.Panel().W(14)
			if it.checked {
				mark = icon(icCheck, 13, "$accent").W(14)
			}
			text := caution.VStack().Gap(2).Align("stretch").Fill(1).Kids(caution.Label(it.label).FontSize(13))
			if it.detail != "" {
				text.Add(caution.Label(it.detail).FontSize(11).Color(it.detailColor).Wrap())
			}
			line.Kids(mark, text)
		default:
			line.Kids(icon(it.glyph, 13, "$inkFaint"), caution.Label(it.label).FontSize(13))
			if it.detail != "" {
				line.Add(caution.Label(it.detail).FontSize(11).Mono().Color("$inkFaint").Clips().Fill(1))
			} else {
				line.Add(caution.Panel().Fill(1))
			}
		}
		row.Add(line)
		row.Add(caution.Glass().HoverFill("$hover").Anchor(fill()).OnPick(func(_, _ float64, _ *caution.Node) { b.click(i) }))
		into.Add(row)
		rows = append(rows, row)
	}
	return rows
}

func (b *newBar) renderChips() {
	type chipSpec struct {
		glyph, text, key string
		set              bool
	}
	wt := "Same folder"
	if b.wt {
		wt = "New branch"
		if b.base != "" {
			wt = b.base + " → new branch"
		}
	}
	model := cmpOr(b.model, "Default")
	if b.effort != "" {
		model += " · " + b.effort
	}
	specs := []chipSpec{
		{icBot, providerName(b.provider), "agent", b.provider != "" && b.provider != "claude"},
		{icBrain, model, "model", b.model != "" || b.effort != ""},
		{icHand, modeLabels[indexOf(modes, b.mode)], "mode", b.mode != "default"},
		{icBranch, wt, "worktree", b.wt},
	}
	if len(b.hostNames) > 1 || len(b.accNames) > 1 {
		host := cmpOr(b.on, hereTitle)
		if len(b.accNames) > 1 && b.accPick > 0 {
			host += " · " + b.accNames[b.accPick]
		}
		specs = append(specs, chipSpec{icServer, host, "host", b.on != ""})
	}
	goal := "Goal"
	if b.goal != "" {
		goal = b.goal
		if utf8.RuneCountInString(goal) > 24 {
			goal = string([]rune(goal)[:23]) + "…"
		}
	}
	specs = append(specs, chipSpec{icTarget, goal, "goal", b.goal != ""})
	key := fmt.Sprint(specs)
	if key == b.chipKey {
		return
	}
	b.chipKey = key
	b.chips.Clear()
	b.chipX = map[string]float64{}
	x := 12.0
	for _, c := range specs {
		c := c
		b.chipX[c.key] = x
		x += chipW(c.text) + 6
		fn := func() { b.openChip(c.key) }
		if c.key == "goal" {
			fn = func() { b.edit("goal") }
		}
		b.chips.Add(barChip(c.glyph, c.text, c.set, 22, fn))
	}
}

func chipW(text string) float64 { return drawnW(text, 11, gfx.FontOpts{Weight: 550}) + 32 }

func barChip(glyph, text string, set bool, h float64, fn func()) *caution.Node {
	ic, ink := "$inkFaint", "$inkDim"
	c := caution.Panel().W(chipW(text)).H(h).Bg("$panelAlt").Radius(5).Clips()
	if set {
		ic, ink = "$accent", "$ink"
		c.Border("$controlEdge", 1)
	}
	return c.Kids(
		icon(glyph, 11, ic).Anchor(caution.A{Left: px(8), CenterY: px(0)}),
		caution.Label(text).FontSize(11).Weight(550).Color(ink).SingleLine().Anchor(caution.A{Left: px(23), CenterY: px(0)}),
		caution.Glass().HoverFill("$hover").Anchor(fill()).OnPick(func(_, _ float64, _ *caution.Node) { fn() }),
	)
}

func listH(items []barItem, w float64) float64 {
	if len(items) == 0 {
		return 0
	}
	h := barHeadH + 8
	for _, it := range items {
		h += itemH(it, w)
	}
	return h
}

func itemH(it barItem, w float64) float64 {
	if it.head {
		return barHeadH
	}
	if it.detail == "" || it.detailColor == "" {
		return barRowH
	}
	lines := math.Ceil(drawnW(it.detail, 11, gfx.FontOpts{}) / max(w-60, 1))
	return 34 + 15*max(lines, 1)
}

func (b *newBar) topH() float64 { return 54 + float64(b.rowsN-1)*20 }

func (b *newBar) height() float64 {
	h := b.topH()
	if b.layer == barBase {
		h += listH(b.items, barW-12)
	}
	if b.errShown {
		h += barErrH
	}
	return h + barFootH
}

func (b *newBar) menuX() float64 {
	x, ok := b.chipX[b.menuAt]
	if !ok {
		x = barW - barMenuW - 10
	}
	return min(max(x, 6), barW-barMenuW-6)
}

func (b *newBar) size() {
	h := b.height()
	b.list.Anchor(caution.A{Left: px(6), Right: px(6), Top: px(b.topH() + 2)})
	b.foot.Anchor(caution.A{Left: px(1), Right: px(1), Top: px(h - barFootH - 1)})
	kids := []*caution.Node{b.top, b.list, b.foot}
	if b.errShown {
		kids = append(kids, b.errL.Anchor(caution.A{Left: px(16), Right: px(16), Top: px(h - barFootH - barErrH + 2)}))
	}
	b.d.SetKids(kids...)
	b.d.CardSize(barW, h).Anchor(caution.A{Left: px(0), Right: px(0), Top: px(-b.bodyH), Bottom: px(-(2*barTop + h))})
	if b.layer == barBase {
		b.wrap.SetKids(b.d)
		return
	}
	left := (b.bodyW-barW)/2 + b.menuX()
	top, mh := menuSpot(listH(b.items, barMenuW-8)+4, b.bodyH, h)
	b.menu.CardSize(barMenuW, mh).Anchor(caution.A{Left: px(left), Top: px(top), Right: px(b.bodyW - left - barMenuW), Bottom: px(b.bodyH - top - mh)})
	b.wrap.SetKids(b.d, b.menu)
}

func menuSpot(want, bodyH, barH float64) (top, h float64) {
	const gap, edge = 6.0, 8.0
	below := bodyH - (barTop + barH + gap) - edge
	above := barTop - gap - edge
	if want <= below || below >= above {
		return barTop + barH + gap, max(min(want, below), 0)
	}
	h = min(want, above)
	return barTop - gap - h, h
}

func (b *newBar) place(show func()) {
	at := func(w, h float64) {
		b.bodyW, b.bodyH = w, h
		b.size()
	}
	if b.v.barBodyH > 0 {
		at(b.v.barBodyW, b.v.barBodyH)
		show()
		show = nil
	}
	b.v.body.Bounds(func(_, _, w, h float64) {
		b.v.barBodyW, b.v.barBodyH = w, h
		if b.v.bar != b {
			return
		}
		if show != nil {
			at(w, h)
			show()
		} else if (w != b.bodyW || h != b.bodyH) && b.open() {
			at(w, h)
		}
	})
}

func (b *newBar) refit() {
	b.v.body.Bounds(func(_, _, w, h float64) {
		b.v.barBodyW, b.v.barBodyH = w, h
		if b.open() {
			b.bodyW, b.bodyH = w, h
			b.size()
		}
	})
}

func (b *newBar) nav(d int) {
	if len(b.items) == 0 {
		return
	}
	b.hi = (b.hi + d + len(b.items)) % len(b.items)
	if b.items[b.hi].head {
		b.hi = (b.hi + d + len(b.items)) % len(b.items)
	}
	if it := b.items[b.hi]; it.folder {
		b.chooseFolder(it.value)
	} else {
		b.render()
	}
	if b.hi < len(b.rows) && b.rows[b.hi] != nil {
		b.rows[b.hi].Reveal()
	}
}

func (b *newBar) click(i int) {
	if i >= len(b.items) || b.items[i].head {
		return
	}
	b.hi = i
	it := b.items[i]
	if it.folder {
		b.chooseFolder(it.value)
		b.prompt.Focus()
		return
	}
	it.run()
}

func (b *newBar) enter() {
	if b.layer == barBase && !b.showFolders() {
		b.start()
		return
	}
	if b.hi < len(b.items) && !b.items[b.hi].head {
		b.items[b.hi].run()
	}
}

func (b *newBar) back() {
	switch {
	case b.layer == barChoice:
		b.closeMenu()
	case b.editing != "":
		b.stopEdit()
	case b.forceFolders && !b.promptEmpty():
		b.forceFolders = false
		b.render()
	default:
		b.v.closeDialog()
	}
}

func (b *newBar) toggleFolders() {
	if b.editing != "" {
		b.stopEdit()
	}
	b.layer = barBase
	b.forceFolders = !b.forceFolders || b.promptEmpty()
	b.render()
	b.prompt.Focus()
}

func (b *newBar) openChip(key string) {
	if b.editing != "" {
		b.stopEdit()
	}
	if b.layer == barChoice && b.choice == key {
		b.closeMenu()
		return
	}
	prev := b.choice
	b.choice = key
	items := b.choiceItems()
	if len(items) == 0 {
		b.choice = prev
		return
	}
	if key != b.menuAt {
		b.newMenu()
		b.menuAt = key
	}
	b.layer, b.hi = barChoice, -1
	for i, it := range items {
		if it.checked && b.hi < 0 {
			b.hi = i
		}
	}
	b.hi = max(b.hi, 0)
	b.render()
	if b.hi < len(b.rows) && b.rows[b.hi] != nil {
		b.rows[b.hi].Reveal()
	}
	b.prompt.Focus()
}

func (b *newBar) closeMenu() {
	b.layer = barBase
	b.render()
	b.prompt.Focus()
}

func (b *newBar) edit(kind string) {
	b.layer, b.editing = barBase, kind
	val, ph := b.goal, "Goal: groups sessions working toward one thing"
	if kind == "path" {
		val, ph = "", cmpOr(b.folderPath(b.folder), "/path/to/repo")
	}
	b.field = caution.TextField(val).Placeholder(ph).NavKeys(true).FontSize(14)
	if kind == "path" {
		b.field.Mono()
	}
	b.field.OnInput(func(string) {})
	b.field.OnDismiss(b.back)
	b.field.OnSubmit(func(s string) {
		if b.editing == "goal" {
			b.goal = strings.TrimSpace(s)
			b.stopEdit()
			return
		}
		b.stopEdit()
		b.chooseFolder(strings.TrimSpace(s))
	})
	b.render()
	b.field.Focus()
}

func (b *newBar) stopEdit() {
	b.editing, b.field = "", nil
	b.render()
	b.prompt.Focus()
}

func (b *newBar) browse() {
	go func() {
		dir, err := platform.ChooseFolder("Choose a folder")
		if err != nil || dir == "" {
			return
		}
		b.v.s.Update(func() {
			if b.open() {
				b.chooseFolder(dir)
				b.prompt.Focus()
			}
		})
	}()
}

func (b *newBar) chooseFolder(s string) {
	b.folder = s
	switch b.on {
	case "":
		dir := expandHome(strings.TrimSpace(s))
		b.wt, _ = b.v.hub.wantsWorktree("", dir)
		b.loadBases(dir)
	case cloudHost:
		b.loadBases("")
	default:
		b.v.checkBusy(&b.busy, b.on, strings.TrimSpace(s), func(wt bool) {
			b.wt = wt
			b.render()
		})
		b.loadBases(strings.TrimSpace(s))
	}
	b.render()
}

func (b *newBar) setHost(name string) {
	b.on = name
	b.fillAccounts()
	b.pickModel()
	b.loadAgents()
	if name == "" {
		b.recent = b.v.hub.recentFolders("")
	} else {
		b.recent = b.v.hub.recentFoldersOn(name)
	}
	b.folder = ""
	if len(b.recent) > 0 {
		b.folder = b.recent[0]
	}
	b.chooseFolder(b.folder)
}

func (b *newBar) pickEffort() {
	b.efforts = b.v.hub.efforts(b.provider, b.model)
	if b.efforts == nil || !slices.Contains(b.efforts, b.effort) {
		b.effort = ""
	}
	b.render()
}

func (b *newBar) pickModel() {
	on := b.on
	if on == cloudHost {
		on = ""
	}
	b.models = b.v.hub.modelsOn(on, b.provider)
	if b.model != "" && !slices.Contains(b.models, b.model) {
		b.models = append(b.models, b.model)
	}
	b.pickEffort()
}

func (b *newBar) fillAgents(agents []string) {
	b.agents, b.agentNote = agents, ""
	if len(agents) == 0 {
		where := b.on
		if where == cloudHost {
			where = ""
		}
		b.agentNote = "No coding agent is installed on " + hostLabel(where)
		b.render()
		return
	}
	if !slices.Contains(agents, b.provider) {
		b.provider, b.model = agents[0], ""
		b.pickModel()
	}
	b.render()
}

func (b *newBar) loadAgents() {
	if b.on == "" || b.on == cloudHost {
		b.fillAgents(b.v.hub.agentsHere())
		return
	}
	want, env := b.on, b.set.accountEnv(b.on, b.account)
	b.agents, b.agentNote = nil, "Checking "+want+"…"
	b.render()
	go func() {
		var agents []string
		for _, p := range providers {
			path, err := whichOn(want, env, p)
			if err != nil {
				agents = providers
				break
			}
			if path != "" {
				agents = append(agents, p)
			}
		}
		b.v.s.Update(func() {
			if b.on == want && b.open() {
				b.fillAgents(agents)
			}
		})
	}()
}

func (b *newBar) fillAccounts() {
	b.account, b.accPick = "", 0
	names := []string{"Default"}
	if b.on == cloudHost {
		for _, a := range b.set.Accounts {
			names = append(names, a.Name)
		}
	} else {
		for _, a := range b.set.accounts(b.on) {
			names = append(names, a.Name)
		}
	}
	labels := slices.Clone(names)
	if b.on != cloudHost {
		rooms := b.v.hub.accountRooms(b.on, cmpOr(b.provider, "claude"))
		for i, r := range rooms {
			if i < len(labels) && r.room >= 0 {
				labels[i] += fmt.Sprintf(" · %.0f%% used", 100-r.room)
			}
		}
		if best, ok := bestRoom(rooms); ok && best.room >= 0 {
			b.accPick = max(0, indexOf(names, accountLabel(best.name)))
			b.account = best.name
		}
	}
	b.accNames, b.accLabels = names, labels
	b.render()
}

func (b *newBar) loadBases(dir string) {
	n := b.basesChk.gen.Add(1)
	b.base, b.baseVals, b.baseLabels = "", nil, nil
	if b.on == cloudHost {
		return
	}
	want := b.on
	go func() {
		r, err := opsOn(want).Bases(dir)
		b.v.s.Update(func() {
			if b.basesChk.gen.Load() != n || err != nil || !b.open() {
				return
			}
			first := "HEAD (default)"
			if r.Default != "" {
				first = r.Default + " (default)"
			}
			b.baseVals = append(append([]string{""}, r.Local...), r.Remote...)
			b.baseLabels = append([]string{first}, b.baseVals[1:]...)
			b.render()
		})
	}()
}

func (b *newBar) start() {
	b.errShown = true
	b.size()
	b.v.startSession(b.on, b.account, strings.TrimSpace(b.folder), b.provider, b.model, b.effort, b.mode, b.goal, valueOf(b.prompt), b.base, b.wt, b.errL, b.startBtn, &b.starting)
}

const blurFrag = `
vec4 effect(vec2 uv) {
  vec2 px = 1.0 / u_res;
  vec4 c = vec4(0.0);
  float t = 0.0;
  for (int x = -3; x <= 3; x++) {
    for (int y = -3; y <= 3; y++) {
      float w = exp(-float(x * x + y * y) / 6.0);
      c += src(uv + vec2(float(x), float(y)) * px * 2.5) * w;
      t += w;
    }
  }
  c /= t;
  c.rgb *= 0.7;
  return c;
}`

func (v *View) blurBehind(keep *caution.Node) {
	v.unblur()
	for _, k := range v.body.Children() {
		if k != keep && k.Prop("effect") == nil {
			k.Effect(caution.FX{Frag: blurFrag})
			v.blurred = append(v.blurred, k)
		}
	}
}

func (v *View) unblur() {
	for _, k := range v.blurred {
		k.ClearEffect()
	}
	v.blurred = nil
}
