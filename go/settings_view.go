package main

import (
	"cmp"
	"encoding/json"
	"fmt"
	"maps"
	"os"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"time"

	caution "github.com/nullentropy/caution"

	"switchboard/platform"
	"switchboard/uiscript"
)

var windowed bool

const (
	setMinW, setMaxW = 520.0, 880.0
	setMinH, setMaxH = 420.0, 640.0
	setMargin        = 40.0
	setEdge          = 8.0
	setSideW         = 184.0
	setSideSlim      = 56.0
	setSlimBelow     = 640.0
	setFootH         = 56.0
	setPad           = 28.0
	setCtrlW         = 220.0
	themeCardH       = 76.0
	themeCardMin     = 150.0
	spriteCardH      = 92.0
	spriteCardMin    = 176.0
	cardGap          = 12.0
)

type settingsTab struct{ name, icon string }

var settingsTabs = []settingsTab{
	{"General", icSliders},
	{"Appearance", icPalette},
	{"Animations", icClapper},
	{"Agents", icBrain},
	{"Hosts", icServer},
	{"Operators", icHeadset},
	{"Scripts", icSparkles},
}

func (p *settingsPane) build(tab string) {
	switch tab {
	case "General":
		p.general()
	case "Appearance":
		p.appearance()
	case "Animations":
		p.animations()
	case "Agents":
		p.agents()
	case "Hosts":
		p.hosts()
	case "Operators":
		p.operators()
	case "Scripts":
		p.scripts()
	}
}

func paneShape(v *View, tab string, set Settings) string {
	switch tab {
	case "Appearance":
		return appearanceShape(set)
	case "Animations":
		return strings.Join(spriteNames(set), ",")
	case "Agents":
		return agentsShape(v, set)
	case "Hosts":
		return hostsShape(set)
	case "Operators":
		return operatorsShape(set)
	case "Scripts":
		return scriptsShape(v, set)
	}
	return ""
}

func settingsTabIndex(name string) int {
	return max(0, slices.IndexFunc(settingsTabs, func(t settingsTab) bool { return t.name == name }))
}

type settingsView struct {
	v             *View
	dialog        *caution.Node
	tab           int
	w, h          float64
	slim          bool
	cols          int
	pane          *settingsPane
	rows          []*caution.Node
	paneBox       *caution.Node
	scroll        *caution.Node
	side          *caution.Node
	shape         string
	animGen       int
	animFrames    []func(int)
	note          string
	noteErr       bool
	noteTab       string
	spriteOut     string
	preview       string
	link          *installLink
	linkPreviewed bool
	tests         map[string]*hostTest
}

type settingsPane struct {
	s        *settingsView
	set      Settings
	body     *caution.Node
	syncs    []func(Settings)
	previews []func()
}

func settingsSize(vw, vh float64) (w, h float64) {
	fit := func(view, lo, hi float64) float64 {
		return max(min(hi, view-2*setMargin), min(lo, view-2*setEdge))
	}
	return fit(vw, setMinW, setMaxW), fit(vh, setMinH, setMaxH)
}

func (v *View) bodySize() (float64, float64) {
	w, h := 1320.0, 860.0
	if v.s != nil {
		w, h = v.s.Viewport()
	}
	for _, n := range []*caution.Node{v.header, v.uiBar, v.rule} {
		if n != nil && n.Parent() != nil {
			above, _ := n.Prop("height").(float64)
			h -= above
		}
	}
	return w, h
}

func (v *View) openSettings() {
	if v.settings != nil {
		return
	}
	s := &settingsView{v: v, tab: settingsTabIndex(v.hub.Settings().SettingsTab)}
	if !v.upd.busy {
		v.upd.inline = false
	}
	s.w, s.h = settingsSize(v.bodySize())
	s.dialog = caution.Dialog("Settings").CardSize(s.w, s.h)
	s.layout()
	v.showDialog(s.dialog)
	v.settings = s
	if at, _ := galleryLoadedAt(); galleryStale(at, time.Now()) {
		loadGallery(true, s.galleryLoaded)
	}
}

func (s *settingsView) close() {
	s.animGen++
	s.endPreview()
	s.v.settings = nil
}

func (s *settingsView) fit() {
	w, h := settingsSize(s.v.bodySize())
	if w == s.w && h == s.h {
		return
	}
	s.w, s.h = w, h
	s.dialog.CardSize(w, h)
	if s.slim != (w < setSlimBelow) || s.cols != s.columns() {
		s.layout()
	}
}

func (s *settingsView) sideW() float64 {
	if s.slim {
		return setSideSlim
	}
	return setSideW
}

func (s *settingsView) columns() int {
	card := themeCardMin
	if settingsTabs[s.tab].name == "Animations" {
		card = spriteCardMin
	}
	inner := s.w - s.sideW() - 2*setPad
	return max(1, int((inner+cardGap)/(card+cardGap)))
}

func (s *settingsView) layout() {
	s.slim = s.w < setSlimBelow
	s.dialog.Clear()
	side := s.sideW()
	s.side = caution.VStack().Gap(2).Align("stretch").NoFade().Anchor(caution.A{Left: px(8), Right: px(8), Top: px(10)})
	s.rows = s.rows[:0]
	for i, t := range settingsTabs {
		row := s.sideRow(i, t)
		s.rows = append(s.rows, row)
		s.side.Add(row)
	}
	s.paneBox = caution.Panel().NoFade().Anchor(caution.A{Left: px(side + 1), Right: px(0), Top: px(0), Bottom: px(setFootH)})
	s.scroll = nil
	s.dialog.Kids(
		caution.Panel().W(side).Bg("$panelAlt").RadiusCorners(0, 0, 0, 8).Anchor(caution.A{Left: px(0), Top: px(0), Bottom: px(0)}).Kids(s.side),
		caution.Panel().W(1).Bg("$edgeSoft").Anchor(caution.A{Left: px(side), Top: px(0), Bottom: px(0)}),
		s.paneBox,
		caution.Panel().H(1).Bg("$edgeSoft").Anchor(caution.A{Left: px(side + 1), Right: px(0), Bottom: px(setFootH)}),
		caution.Button("Done").Primary().Anchor(caution.A{Right: px(20), Bottom: px(14)}).OnClick(s.v.closeDialog),
	)
	s.show()
}

func (s *settingsView) sideRow(i int, t settingsTab) *caution.Node {
	on := i == s.tab
	ink, glyph, weight, bg := "$inkDim", "$inkFaint", 500, ""
	if on {
		ink, glyph, weight, bg = "$ink", "$accent", 600, "$control"
	}
	key := platform.ModLabel + fmt.Sprint(i+1)
	row := caution.Panel().H(32).Radius(6)
	if bg != "" {
		row.Bg(bg)
	}
	if s.slim {
		row.Kids(icon(t.icon, 16, glyph).Anchor(caution.A{CenterX: px(0), CenterY: px(0)}))
	} else {
		row.Kids(
			icon(t.icon, 15, glyph).Anchor(caution.A{Left: px(10), CenterY: px(0)}),
			caution.Label(t.name).FontSize(13).Weight(weight).Color(ink).Anchor(caution.A{Left: px(34), CenterY: px(0)}),
			caution.Label(key).FontSize(11).Mono().Color("$inkFaint").Anchor(caution.A{Right: px(10), CenterY: px(0)}),
		)
	}
	return row.Kids(caution.Glass().HoverFill("$hover").Anchor(fill()).Tip(t.name + "  ·  " + key).
		OnPick(func(_, _ float64, _ *caution.Node) { s.pick(i) }))
}

func (s *settingsView) pick(i int) {
	if i < 0 || i >= len(settingsTabs) || i == s.tab {
		return
	}
	s.tab = i
	s.endPreview()
	name := settingsTabs[i].name
	go s.v.hub.UpdateSettings(func(set *Settings) { set.SettingsTab = name })
	s.side.Clear()
	s.rows = s.rows[:0]
	for k, t := range settingsTabs {
		row := s.sideRow(k, t)
		s.rows = append(s.rows, row)
		s.side.Add(row)
	}
	s.paneBox.Clear()
	s.scroll = nil
	s.show()
}

func (s *settingsView) show() {
	s.animGen++
	s.animFrames = nil
	s.cols = s.columns()
	t := settingsTabs[s.tab]
	set := s.v.hub.Settings()
	s.shape = paneShape(s.v, t.name, set)
	p := &settingsPane{s: s, set: set,
		body: caution.VStack().Gap(0).Align("stretch").Anchor(caution.A{Left: px(setPad), Right: px(setPad), Top: px(22)})}
	p.body.Add(caution.Label(t.name).FontSize(18).Weight(650).H(28))
	p.linked(t.name)
	p.build(t.name)
	p.body.Add(caution.Panel().H(24))
	s.pane = p
	if s.scroll == nil {
		s.scroll = s.paneBox.Add(caution.Scroll().Anchor(fill()))
	}
	s.scroll.SetKids(p.body)
	s.animate()
}

func (s *settingsView) refresh(set Settings) {
	if paneShape(s.v, settingsTabs[s.tab].name, set) != s.shape {
		s.show()
		return
	}
	s.pane.set = set
	for _, sync := range s.pane.syncs {
		sync(set)
	}
}

func (p *settingsPane) section(title, note string) {
	p.body.Add(caution.Panel().H(22))
	p.body.Add(caution.Label(title).FontSize(13).Weight(600).Color("$ink"))
	if note != "" {
		p.body.Add(caution.Panel().H(4))
		p.body.Add(caution.Label(note).FontSize(12).Color("$inkFaint").Wrap())
	}
	p.body.Add(caution.Panel().H(8))
}

func (p *settingsPane) row(title, desc string, control *caution.Node) {
	p.rowWith(rowText(title, desc), control)
}

func rowText(title, desc string) *caution.Node {
	text := caution.VStack().Gap(3).Align("stretch")
	if title != "" {
		text.Add(caution.Label(title).FontSize(13).Color("$ink").Wrap())
	}
	if desc != "" {
		text.Add(caution.Label(desc).FontSize(12).Color("$inkFaint").Wrap())
	}
	return text
}

func (p *settingsPane) rowWith(text, control *caution.Node) {
	col := caution.GridCol{Align: "end"}
	if control.Type() == "select" {
		col.Px = p.ctrlW()
		control.W(col.Px)
	}
	p.body.Add(caution.Panel().H(1).Bg("$edgeSoft"))
	p.body.Add(caution.VStack().Pad(12).Gap(0).Align("stretch").Kids(
		caution.Grid([]caution.GridCol{{Weight: 1, Align: "stretch"}, col}).ColGap(16).Kids(text, control),
	))
}

func (p *settingsPane) ctrlW() float64 {
	return min(setCtrlW, (p.s.w-p.s.sideW()-2*setPad)/2)
}

func (p *settingsPane) toggle(title, desc string, on func(Settings) bool, flip func(*Settings, bool)) {
	cb := caution.Checkbox("", on(p.set))
	cb.OnToggle(func(b bool) { p.s.v.hub.UpdateSettings(func(s *Settings) { flip(s, b) }) })
	p.syncs = append(p.syncs, func(set Settings) { syncChecked(cb, on(set)) })
	p.row(title, desc, cb)
}

func syncChecked(cb *caution.Node, on bool) {
	if b, _ := cb.Prop("checked").(bool); b != on {
		cb.SetChecked(on)
	}
}

func syncSelected(sel *caution.Node, i int) {
	if cur, _ := sel.Prop("selected").(int); cur != i {
		sel.SetProp("selected", i)
	}
}

func (p *settingsPane) general() {
	p.section("Tour", "")
	p.row("Show the tour", "Bean shows you around again.",
		caution.Button("Show the tour").OnClick(func() {
			p.s.v.closeDialog()
			p.s.v.startTour()
		}))
	p.section("What's new", "")
	p.row("Release notes", "What changed in each version of Switchboard.",
		caution.Button("What's new").OnClick(func() {
			p.s.v.closeDialog()
			p.s.v.showAllNews()
		}))
	p.section("Sound", "")
	p.toggle("Play a sound when a session needs you", "Plays a soft tone when a session asks a question or waits for approval.",
		func(s Settings) bool { return s.Sounds }, func(s *Settings, b bool) { s.Sounds = b })
	if runtime.GOOS == "darwin" {
		p.section("Menu bar", "")
		p.toggle("Show sessions that need you in the menu bar", "Lists each waiting session with its question or request. Allow, deny or pick an answer from the menu.",
			func(s Settings) bool { return s.MenuBar }, func(s *Settings, b bool) { s.MenuBar = b })
	}
	if platform.HasNotifications {
		p.section("Notify me when", "Shown while Switchboard is in the background.")
		for _, e := range notifyEvents {
			p.toggle(e.label, e.help, func(s Settings) bool { return !slices.Contains(s.NotifyOff, e.key) }, func(s *Settings, b bool) {
				s.NotifyOff = slices.DeleteFunc(slices.Clone(s.NotifyOff), func(k string) bool { return k == e.key })
				if !b {
					s.NotifyOff = append(s.NotifyOff, e.key)
				}
			})
		}
	}
	p.section("Clean up", "")
	cleanNames := []string{"Archive", "Remove"}
	cleanIndex := func(set Settings) int { return map[bool]int{true: 0, false: 1}[set.cleanArchives()] }
	clean := caution.Select(cleanNames, cleanIndex(p.set)).OnSelect(func(i int) {
		p.s.v.hub.UpdateSettings(func(s *Settings) { s.CleanUp = map[int]string{0: "", 1: "remove"}[i] })
	})
	p.syncs = append(p.syncs, func(set Settings) { syncSelected(clean, cleanIndex(set)) })
	p.row("Finished sessions", "What the broom button does with finished sessions and goals. Archive takes them off the wall and keeps them, with their worktrees, under Archived sessions. Remove deletes them, and skips any whose worktree holds unsaved work.", clean)
	p.section("Branches", "")
	p.toggle("Pull requests and merges", "Adds a pull request, checks and merge button to a worktree session's header and menu. Uses gh or glab when installed, and a local squash merge for other remotes.",
		func(s Settings) bool { return s.Finish }, func(s *Settings, b bool) { s.Finish = b })
	p.section("Chrome", "")
	p.toggle("Let Claude sessions use Chrome", "Lets Claude sessions use your Chrome and its logins.", func(s Settings) bool { return s.Chrome }, func(s *Settings, b bool) { s.Chrome = b })
	p.section("Updates", "")
	p.toggle("Update automatically", "Downloads new versions in the background. Switchboard offers a restart when one is ready.",
		func(s Settings) bool { return !s.UpdatesOff }, func(s *Settings, b bool) { s.UpdatesOff = !b })
	u := &p.s.v.upd
	u.box = caution.VStack().Gap(6).Align("stretch")
	u.ctl = caution.HStack().Gap(8).Align("center")
	p.s.v.drawUpdateInline()
	p.rowWith(rowText("Version", "Switchboard "+strings.TrimPrefix(version, "v")).Add(u.box), u.ctl)
}

func appearanceShape(set Settings) string {
	return strings.Join(themeNames(set), ",") + "|" + strings.Join(uiNamesIn(set), ",") + "|" + fmt.Sprint(themeTokensSig(set))
}

func themeTokensSig(set Settings) []string {
	var sig []string
	for _, n := range themeNames(set) {
		t := themeTokens(set, n)
		sig = append(sig, t["bg"]+t["panel"]+t["accent"]+t["ink"])
	}
	return sig
}

func (p *settingsPane) appearance() {
	v := p.s.v
	names := themeNames(p.set)
	theme := caution.Select(names, indexOf(names, p.set.Theme)).OnSelect(func(i int) {
		v.hub.UpdateSettings(func(s *Settings) { s.Theme = names[i] })
	})
	p.syncs = append(p.syncs, func(set Settings) { syncSelected(theme, indexOf(names, set.Theme)) })
	p.body.Add(caution.Panel().H(14))
	p.row("Theme", "Sets the colors of every window.", theme)
	p.body.Add(caution.Panel().H(4))
	p.themeGrid(names)
	p.shareTheme()
	p.galleryThemes()

	uiNames := append([]string{uiscript.DefaultName}, uiNamesIn(p.set)...)
	uiIndex := func(set Settings) int { return max(0, indexOf(uiNames, set.Interface)) }
	pickUI := caution.Select(uiNames, uiIndex(p.set)).OnSelect(func(i int) {
		name := ""
		if i > 0 {
			name = uiNames[i]
		}
		v.useUI(name)
	})
	p.syncs = append(p.syncs, func(set Settings) { syncSelected(pickUI, uiIndex(set)) })
	p.body.Add(caution.Panel().H(22))
	p.row("Interface", interfaceHelp(), pickUI)
	p.row("", "Go back to the built-in layout.",
		caution.Button("Reset to Default").OnClick(func() { v.useUI("") }))
}

func (p *settingsPane) shareTheme() {
	s := p.s
	export := caution.Button("Export").OnClick(func() {
		set := s.v.hub.Settings()
		b, err := exportTheme(set, set.Theme)
		s.saveExport(set.Theme, b, err)
	})
	p.share("theme", "Save the current theme as a file you can send to someone.", export)
}

func (p *settingsPane) shareSprite(names []string) {
	s := p.s
	if !slices.Contains(names, s.spriteOut) {
		s.spriteOut = names[0]
	}
	pick := caution.Select(names, indexOf(names, s.spriteOut)).OnSelect(func(i int) { s.spriteOut = names[i] }).W(p.ctrlW() - 80)
	export := caution.Button("Export").OnClick(func() {
		b, err := exportSprite(s.v.hub.Settings(), s.spriteOut)
		s.saveExport(s.spriteOut, b, err)
	})
	p.share("animation", "Save an animation as a file you can send to someone.",
		caution.HStack().Gap(8).Kids(pick, export))
}

func (p *settingsPane) share(noun, desc string, export *caution.Node) {
	s := p.s
	p.body.Add(caution.Panel().H(10))
	p.row("Export "+noun, desc, export)
	if windowed {
		p.row("Import "+noun, "Pick a file, or drop it on this window.", caution.Button("Import").OnClick(func() { s.chooseImport("Import " + noun) }))
	} else {
		p.row("Import "+noun, "Drop the file on this window.", caution.Panel())
	}
	if s.note != "" && s.noteTab == settingsTabs[s.tab].name {
		p.body.Add(caution.Label(s.note).FontSize(12).Color(map[bool]string{true: "$stFail", false: "$inkDim"}[s.noteErr]).Wrap())
	}
}

func (s *settingsView) chooseImport(title string) {
	v := s.v
	s.chooseFile(title, "", false, func(path string) {
		data, err := os.ReadFile(path)
		if err != nil {
			v.settings.noteShare("", err)
			return
		}
		v.settings.importFile(data)
	})
}

func (s *settingsView) saveExport(title string, data []byte, err error) {
	name := shareFileName(title)
	if err != nil || !windowed {
		if err == nil && s.v.s != nil {
			s.v.s.SaveFile(name, data)
		}
		s.noteShare(fmt.Sprintf("Downloaded %s.", name), err)
		return
	}
	v := s.v
	s.chooseFile("Export "+title, name, true, func(path string) {
		v.settings.noteShare("Saved "+path+".", os.WriteFile(path, data, 0o644))
	})
}

func (s *settingsView) chooseFile(title, name string, save bool, done func(path string)) {
	v := s.v
	if !platform.HasFileDialog {
		v.pickFile(title, name, save, func(path string) {
			v.openSettings()
			done(path)
		})
		return
	}
	go func() {
		pick := func() (string, error) { return platform.ChooseFile(title) }
		if save {
			pick = func() (string, error) { return platform.ChooseSaveFile(title, name) }
		}
		path, err := pick()
		v.s.Update(func() {
			switch {
			case v.settings != s:
			case err != nil:
				s.noteShare("", err)
			case path != "":
				done(path)
			}
		})
	}()
}

func (s *settingsView) importFile(data []byte) {
	var keys map[string]json.RawMessage
	_ = json.Unmarshal(data, &keys)
	_, frames := keys["frames"]
	_, colors := keys["colors"]
	if !frames && !colors {
		s.noteShare("", fmt.Errorf("not a theme or animation file: it has no \"colors\" or \"frames\""))
		return
	}
	if frames {
		title, def, err := parseSpriteFile(data)
		if err != nil {
			s.noteShareOn("Animations", "", err)
			return
		}
		saveSprite(s.v.hub, title, def)
		s.noteShareOn("Animations", fmt.Sprintf("Imported %s and turned it on.", title), nil)
		return
	}
	t, err := parseThemeFile(s.v.hub.Settings(), data)
	if err != nil {
		s.noteShareOn("Appearance", "", err)
		return
	}
	saveTheme(s.v.hub, t)
	s.noteShareOn("Appearance", fmt.Sprintf("Imported %s.", t.Name), nil)
}

func (s *settingsView) noteShare(msg string, err error) {
	s.noteShareOn(settingsTabs[s.tab].name, msg, err)
}

func (s *settingsView) noteShareOn(tab, msg string, err error) {
	s.note, s.noteErr, s.noteTab = msg, err != nil, tab
	if err != nil {
		s.note = err.Error()
	}
	if settingsTabs[s.tab].name == tab {
		s.show()
	} else {
		s.pick(settingsTabIndex(tab))
	}
}

func interfaceHelp() string {
	help := "The layout every window shows. Ask the dispatcher to draw a new one."
	if platform.ShiftAtStart {
		help += " Hold Shift while Switchboard starts to return to Default."
	}
	return help
}

func (p *settingsPane) themeGrid(names []string) {
	v := p.s.v
	cols := make([]caution.GridCol, p.s.cols)
	for i := range cols {
		cols[i] = caution.GridCol{Weight: 1, Align: "stretch"}
	}
	var cells []*caution.Node
	for _, name := range names {
		t := themeTokens(p.set, name)
		frame := caution.Panel().H(themeCardH).Radius(8).Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)})
		check := icon(icCheck, 13, "$accent").Anchor(caution.A{Right: px(2), Bottom: px(4)})
		mark := func(set Settings) {
			on := set.Theme == name
			frame.Border(map[bool]string{true: "$accent", false: "$edge"}[on], map[bool]float64{true: 2, false: 1}[on])
			check.SetColor(map[bool]string{true: "$accent", false: "#00000000"}[on])
		}
		mark(p.set)
		p.syncs = append(p.syncs, mark)
		cells = append(cells, caution.Panel().H(themeCardH+26).Kids(
			themePreview(t).Anchor(caution.A{Left: px(3), Right: px(3), Top: px(3)}),
			frame,
			caution.Label(name).FontSize(12).Color("$inkDim").Anchor(caution.A{Left: px(2), Bottom: px(4)}),
			check,
			caution.Glass().HoverFill("$hover").Anchor(fill()).Tip(name).
				OnPick(func(_, _ float64, _ *caution.Node) { go v.hub.UpdateSettings(func(s *Settings) { s.Theme = name }) }),
		))
	}
	p.body.Add(caution.VStack().Pad(4).Gap(0).Align("stretch").Kids(
		caution.Grid(cols).ColGap(cardGap).RowGap(cardGap).Kids(cells...)))
}

func themePreview(t map[string]string) *caution.Node {
	tile := func(dot string) *caution.Node {
		return caution.Panel().Fill(1).Bg(t["panel"]).Radius(4).Border(t["edgeSoft"], 1).Kids(
			caution.Panel().W(6).H(6).Radius(3).Bg(t[dot]).Anchor(caution.A{Left: px(7), Top: px(8)}),
			caution.Panel().H(4).Radius(2).Bg(t["ink"]).Anchor(caution.A{Left: px(18), Right: px(12), Top: px(9)}),
			caution.Panel().H(3).Radius(2).Bg(t["inkFaint"]).Anchor(caution.A{Left: px(7), Right: px(20), Top: px(21)}),
			caution.Panel().H(3).Radius(2).Bg(t["inkFaint"]).Anchor(caution.A{Left: px(7), Right: px(30), Top: px(29)}),
		)
	}
	return caution.Panel().H(themeCardH-6).Radius(6).Bg(t["bg"]).Clips().Kids(
		caution.Panel().H(12).Bg(t["titlebar"]).Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)}),
		caution.Panel().W(18).H(4).Radius(2).Bg(t["accent"]).Anchor(caution.A{Right: px(8), Top: px(4)}),
		caution.HStack().Gap(6).Align("stretch").Anchor(caution.A{Left: px(8), Right: px(8), Top: px(20), Bottom: px(8)}).Kids(
			tile("stWork"), tile("stNeed"), tile("stReady")),
	)
}

func (p *settingsPane) animations() {
	v := p.s.v
	p.toggle("Idle animations", "", func(s Settings) bool { return !s.IdleOff }, func(s *Settings, b bool) { s.IdleOff = !b })
	p.section("While a session works", "One of these plays beside a working session, picked at random from the ones turned on. At least one needs to be enabled.")
	names := spriteNames(p.set)
	cols := make([]caution.GridCol, p.s.cols)
	for i := range cols {
		cols[i] = caution.GridCol{Weight: 1, Align: "stretch"}
	}
	still := reduceMotion()
	var cells []*caution.Node
	for _, name := range names {
		sp, _ := spriteNamed(p.set, name)
		if v.s != nil {
			urls := []string{spriteFrame(p.set, name, sp.still)}
			if !still {
				for i := range sp.frames {
					urls = append(urls, spriteFrame(v.set, name, i))
				}
			}
			v.s.Preload(urls...)
		}
		img := caution.Image(spriteFrame(p.set, name, sp.still)).W(spriteW * 3).H(spriteH * 3).
			Anchor(caution.A{CenterX: px(0), Top: px(16)})
		if !still && sp.frames > 1 {
			p.s.animFrames = append(p.s.animFrames, func(tick int) {
				img.SetSrc(spriteFrame(p.s.v.set, name, tick%sp.frames))
			})
		}
		var cb *caution.Node
		toggle := func(b bool) {
			kept := true
			v.hub.UpdateSettings(func(s *Settings) { kept = setSpriteOn(s, name, b) })
			if !kept {
				cb.SetChecked(true)
			}
		}
		cb = caution.Checkbox("", slices.Contains(spritesOn(p.set), name)).OnToggle(toggle)
		p.syncs = append(p.syncs, func(set Settings) { syncChecked(cb, slices.Contains(spritesOn(set), name)) })
		cells = append(cells, caution.Panel().H(spriteCardH).Radius(8).Bg("$panelInset").Border("$edgeSoft", 1).Clips().Kids(
			img, cb.Anchor(caution.A{Left: px(12), Bottom: px(10)}),
			caution.Label(name).FontSize(13).Color("$ink").Anchor(caution.A{Left: px(34), Right: px(12), Bottom: px(10)}),
			caution.Glass().H(24).Anchor(caution.A{Left: px(34), Right: px(12), Bottom: px(6)}).Tip(name).
				OnPick(func(_, _ float64, _ *caution.Node) {
					on, _ := cb.Prop("checked").(bool)
					cb.SetChecked(!on)
					toggle(!on)
				})))
	}
	p.body.Add(caution.VStack().Pad(4).Gap(0).Align("stretch").Kids(
		caution.Grid(cols).ColGap(cardGap).RowGap(cardGap).Kids(cells...)))
	p.shareSprite(names)
	p.gallerySprites()
}

func (s *settingsView) animate() {
	if len(s.animFrames) == 0 || s.v.s == nil {
		return
	}
	gen, sess := s.animGen, s.v.s
	tick := 0
	var step func()
	step = func() {
		time.AfterFunc(busyFrame, func() {
			sess.Update(func() {
				if gen != s.animGen {
					return
				}
				if sess.Visible() {
					tick++
					for _, f := range s.animFrames {
						f(tick)
					}
				}
				step()
			})
		})
	}
	step()
}

func agentsShape(v *View, set Settings) string {
	models, cur := v.hub.dispatcherModelChoices()
	return fmt.Sprint(set.Provider, v.hub.models(set.Provider), v.hub.efforts(set.Provider, set.Model), models, cur)
}

func (p *settingsPane) agents() {
	v := p.s.v
	update := func(fn func(*Settings)) { v.hub.UpdateSettings(fn) }

	models, cur := v.hub.dispatcherModelChoices()
	dmodel := caution.Select(models, cur).OnSelect(func(i int) {
		model := ""
		if i > 0 {
			model = models[i]
		}
		v.hub.SetDispatcherModel(model)
	})
	p.section("Dispatcher", "")
	p.row("Model", "The "+providerName(providerOf(v.hub.Dispatcher.Snapshot().Meta))+" model the dispatcher runs on.", dmodel)

	p.section("New sessions", "New session starts with these. Starting a session saves the choices you made there.")
	labels := make([]string, len(providers))
	for i, pr := range providers {
		labels[i] = providerName(pr)
	}
	prov := caution.Select(labels, indexOf(providers, p.set.Provider)).OnSelect(func(i int) {
		update(func(s *Settings) {
			if providers[i] != s.Provider {
				s.Model, s.Effort = "", ""
			}
			s.Provider = providers[i]
		})
	})
	p.row("Agent", "The coding agent each new session runs.", prov)

	mnames := append([]string{"Default"}, v.hub.models(p.set.Provider)...)
	if m := p.set.Model; m != "" && !slices.Contains(mnames, m) {
		mnames = append(mnames, m)
	}
	model := caution.Select(mnames, indexOf(mnames, p.set.Model)).OnSelect(func(i int) {
		update(func(s *Settings) {
			s.Model = ""
			if i > 0 {
				s.Model = mnames[i]
			}
			if !slices.Contains(v.hub.efforts(s.Provider, s.Model), s.Effort) {
				s.Effort = ""
			}
		})
	})
	p.syncs = append(p.syncs, func(set Settings) { syncSelected(model, indexOf(mnames, set.Model)) })
	p.row("Model", "Default lets the agent choose.", model)

	if opts := v.hub.efforts(p.set.Provider, p.set.Model); opts != nil {
		enames := append([]string{"Default"}, opts...)
		effort := caution.Select(enames, max(0, slices.Index(enames, p.set.Effort))).OnSelect(func(i int) {
			update(func(s *Settings) {
				s.Effort = ""
				if i > 0 {
					s.Effort = enames[i]
				}
			})
		})
		p.syncs = append(p.syncs, func(set Settings) { syncSelected(effort, max(0, slices.Index(enames, set.Effort))) })
		p.row("Effort", "How hard the model thinks before it answers.", effort)
	} else {
		p.row("Effort", providerName(p.set.Provider)+" has no effort setting.", caution.Panel().W(1).H(26))
	}

	modeIndex := func(set Settings) int { return indexOf(modes, cmp.Or(set.Mode, "default")) }
	mode := caution.Select(modeLabels, modeIndex(p.set)).OnSelect(func(i int) {
		update(func(s *Settings) { s.Mode = modes[i] })
	})
	p.syncs = append(p.syncs, func(set Settings) { syncSelected(mode, modeIndex(set)) })
	p.row("Permissions", "What a session may do before it asks you.", mode)
	ruleIndex := func(set Settings) int { return indexOf(worktreeRules, set.worktreeRule()) }
	rule := caution.Select(worktreeRuleLabels, ruleIndex(p.set)).OnSelect(func(i int) {
		update(func(s *Settings) { s.Worktrees = worktreeRules[i] })
	})
	p.syncs = append(p.syncs, func(set Settings) { syncSelected(rule, ruleIndex(set)) })
	p.row("New sessions use a worktree", "Applies when a start does not choose. Choosing in New session does not change it. A "+policyFile+` in a repo overrides it there with {"worktree": {"use": "never"}}, "always" or "whenBusy".`, rule)
	if n := len(p.set.ApprovedFolders); n > 0 {
		p.row("Approved folders", fmt.Sprintf("The dispatcher may start sessions in %d folders you allowed without asking again.", n),
			caution.Button("Forget").OnClick(func() { update(func(s *Settings) { s.ApprovedFolders = nil }) }))
	}

	p.section("Limits", "Codex and Gemini sessions report no cost, so the goal spend cap cannot count them. A "+policyFile+" in a repo can lower these limits and the allowed permission modes for sessions there, but not raise them.")
	capName := func(set Settings) string {
		if c := set.sessionCap(); c > 0 {
			return fmt.Sprint(c)
		}
		return "No cap"
	}
	var capNames []string
	for _, c := range sessionCapChoices {
		capNames = append(capNames, fmt.Sprint(c))
	}
	if c := capName(p.set); !slices.Contains(capNames, c) && c != "No cap" {
		capNames = append(capNames, c)
	}
	capNames = append(capNames, "No cap")
	sessCap := caution.Select(capNames, indexOf(capNames, capName(p.set))).OnSelect(func(i int) {
		update(func(s *Settings) {
			n, err := strconv.Atoi(capNames[i])
			s.NoSessionCap, s.SessionCap = err != nil, max(n, 0)
		})
	})
	p.syncs = append(p.syncs, func(set Settings) { syncSelected(sessCap, indexOf(capNames, capName(set))) })
	p.row("Running sessions", "The most sessions the dispatcher runs at once, counting those working or waiting on you. Past it, a new session waits and starts when one finishes. Sessions you start yourself do not wait.", sessCap)

	goalName := func(set Settings) string {
		if set.GoalCapUSD > 0 {
			return fmt.Sprintf("$%g", set.GoalCapUSD)
		}
		return "No cap"
	}
	goalNames := []string{"No cap"}
	for _, c := range goalCapChoices {
		goalNames = append(goalNames, fmt.Sprintf("$%g", c))
	}
	if g := goalName(p.set); !slices.Contains(goalNames, g) {
		goalNames = append(goalNames, g)
	}
	goalCap := caution.Select(goalNames, indexOf(goalNames, goalName(p.set))).OnSelect(func(i int) {
		update(func(s *Settings) {
			s.GoalCapUSD, _ = strconv.ParseFloat(strings.TrimPrefix(goalNames[i], "$"), 64)
		})
	})
	p.syncs = append(p.syncs, func(set Settings) { syncSelected(goalCap, indexOf(goalNames, goalName(set))) })
	p.row("Goal spend cap", "When a goal's known cost reaches this, the dispatcher cannot start or message its sessions. Your own messages still go through.", goalCap)
}

func (s *settingsView) endPreview() {
	if s.preview != "" {
		s.preview = ""
		s.v.applyTheme(s.v.set)
		s.markPreview()
	}
}

func (s *settingsView) togglePreview(t galleryTheme) {
	if s.preview == t.ID {
		s.endPreview()
		return
	}
	s.preview = t.ID
	set := s.v.set
	key := "gallery:" + t.ID
	set.Themes = maps.Clone(set.Themes)
	if set.Themes == nil {
		set.Themes = map[string]map[string]string{}
	}
	set.Themes[key] = t.Tokens
	set.ThemeLooks = maps.Clone(set.ThemeLooks)
	if set.ThemeLooks == nil {
		set.ThemeLooks = map[string]themeLook{}
	}
	set.ThemeLooks[key] = t.Look
	set.Theme = key
	s.v.applyTheme(set)
	s.markPreview()
}

func (s *settingsView) markPreview() {
	if s.pane == nil {
		return
	}
	for _, mark := range s.pane.previews {
		mark()
	}
}

func (s *settingsView) galleryLoaded() {
	s.v.s.Update(func() {
		if s.v.settings == s {
			s.show()
		}
	})
}

func (p *settingsPane) gallery(note string) *gallery {
	s := p.s
	if demoRun {
		return nil
	}
	p.section("Gallery", note)
	g, loading, err := galleryNow()
	switch {
	case err != nil && !loading && g == nil:
		p.row("", err.Error(), caution.Button("Try again").OnClick(func() { loadGallery(true, s.galleryLoaded) }))
		return nil
	case g == nil:
		loadGallery(false, s.galleryLoaded)
		p.body.Add(caution.Label("Loading the gallery.").FontSize(12).Color("$inkFaint"))
		return nil
	case len(g.Themes)+len(g.Sprites) == 0:
		p.body.Add(caution.Label("The gallery is empty.").FontSize(12).Color("$inkFaint"))
	}
	return g
}

func (p *settingsPane) galleryCards(cells []*caution.Node) {
	cols := make([]caution.GridCol, p.s.cols)
	for i := range cols {
		cols[i] = caution.GridCol{Weight: 1, Align: "stretch"}
	}
	p.body.Add(caution.VStack().Pad(4).Gap(0).Align("stretch").Kids(
		caution.Grid(cols).ColGap(cardGap).RowGap(cardGap).Kids(cells...)))
}

const galleryTextH = 36.0

func galleryByline(name, author string, inset, bottom float64, installed bool, get func()) *caution.Node {
	const room = 78.0
	action := caution.Button("Install").OnClick(get)
	if installed {
		action = caution.Label("Installed").FontSize(12).Color("$inkFaint")
	}
	return caution.Panel().H(galleryTextH).Anchor(caution.A{Left: px(inset), Right: px(inset), Bottom: px(bottom)}).Kids(
		caution.Label(name).FontSize(12).Color("$ink").Anchor(caution.A{Left: px(0), Right: px(room), Top: px(2)}),
		caution.Label("by "+author).FontSize(11).Color("$inkFaint").Anchor(caution.A{Left: px(0), Right: px(room), Top: px(19)}),
		action.Anchor(caution.A{Right: px(0), CenterY: px(0)}),
	)
}

func (p *settingsPane) galleryThemes() {
	s, v := p.s, p.s.v
	g := p.gallery("Themes people have shared. Click one to try it on this window, and install the ones you like.")
	if g == nil {
		return
	}
	if len(g.Themes) == 0 {
		return
	}
	var cells []*caution.Node
	for _, t := range g.Themes {
		frame := caution.Panel().H(themeCardH).Radius(8).Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)})
		mark := func() {
			on := s.preview == t.ID
			frame.Border(map[bool]string{true: "$accent", false: "$edge"}[on], map[bool]float64{true: 2, false: 1}[on])
		}
		mark()
		p.previews = append(p.previews, mark)
		cells = append(cells, caution.Panel().H(themeCardH+galleryTextH+8).Kids(
			themePreview(t.Tokens).Anchor(caution.A{Left: px(3), Right: px(3), Top: px(3)}),
			frame,
			caution.Glass().HoverFill("$hover").Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0), Bottom: px(galleryTextH + 8)}).Tip(t.Name).
				OnPick(func(_, _ float64, _ *caution.Node) { s.togglePreview(t) }),
			galleryByline(t.Name, t.Author, 2, 0, themeInstalled(p.set, t), func() {
				s.preview = ""
				saveTheme(v.hub, t.themeDef)
				s.noteShareOn("Appearance", "Installed "+t.Name+".", nil)
			}),
		))
	}
	p.galleryCards(cells)
}

func (p *settingsPane) gallerySprites() {
	s, v := p.s, p.s.v
	g := p.gallery("Animations people have shared. Install one to add it to the ones above.")
	if g == nil {
		return
	}
	if len(g.Sprites) == 0 {
		return
	}
	still := reduceMotion()
	var cells []*caution.Node
	for _, sp := range g.Sprites {
		set := p.set
		set.Sprites = maps.Clone(set.Sprites)
		if set.Sprites == nil {
			set.Sprites = map[string]SpriteDef{}
		}
		set.Sprites[sp.Name] = sp.Def
		n := len(sp.Def.Frames)
		img := caution.Image(spriteFrame(set, sp.Name, sp.Def.Still)).W(spriteW * 3).H(spriteH * 3).
			Anchor(caution.A{CenterX: px(0), Top: px(16)})
		if !still && n > 1 {
			if v.s != nil {
				var urls []string
				for i := range n {
					urls = append(urls, spriteFrame(set, sp.Name, i))
				}
				v.s.Preload(urls...)
			}
			s.animFrames = append(s.animFrames, func(tick int) { img.SetSrc(spriteFrame(set, sp.Name, tick%n)) })
		}
		cells = append(cells, caution.Panel().H(spriteCardH+galleryTextH-24).Radius(8).Bg("$panelInset").Border("$edgeSoft", 1).Clips().Kids(
			img,
			galleryByline(sp.Name, sp.Author, 12, 10, spriteInstalled(p.set, sp), func() {
				saveSprite(v.hub, sp.Name, sp.Def)
				s.noteShareOn("Animations", "Installed "+sp.Name+" and turned it on.", nil)
			}),
		))
	}
	p.galleryCards(cells)
}
