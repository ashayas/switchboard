package main

import (
	"cmp"
	"fmt"
	"slices"
	"strings"

	caution "github.com/nullentropy/caution"

	"switchboard/opmem"
	"switchboard/platform"
)

var operatorColors = []string{"$accent", "$stReady", "$stNeed", "$stFail", "$stBg", "$phRead", "$phEdit", "$inkDim"}

var agencyNames = map[string]string{agencyAdvisor: "Advisor", agencyWorker: "Worker", agencyAutonomous: "Autonomous"}

var agencyHelp = map[string]string{
	agencyAdvisor:    "Proposes a plan and changes nothing until you agree. Runs in Plan mode.",
	agencyWorker:     "Does the task it was given and asks before going beyond it. Asks before edits and commands.",
	agencyAutonomous: "Works on its own and asks only when blocked or before a step that is hard to undo. Edits without asking.",
}

func operatorInk(o Operator) string { return cmp.Or(o.Color, operatorColors[0]) }

func operatorsShape(set Settings) string {
	var b strings.Builder
	for _, o := range set.Operators {
		fmt.Fprint(&b, o.ID, o.Name, o.Color, o.Icon, o.Specialty, o.Agency, ";")
	}
	return b.String()
}

func (p *settingsPane) operators() {
	v := p.s.v
	p.section("Profiles", "An operator is a standing identity with its own memory. Name one in the command bar, as in @Bob, or let the dispatcher pick one by specialty. To hand a session to one, use Send to operator in its menu, or "+platform.ModLabel+"K and @Bob while it is open.")
	for _, o := range p.set.Operators {
		store := operatorStore(o.ID)
		entries, _ := store.Entries()
		runs, _ := store.Runs()
		desc := cmp.Or(strings.TrimSpace(o.Specialty), "No specialty") + " · " + agencyNames[o.agency()] +
			" · " + entriesLabel(len(entries)) + " · " + plural(len(runs), "run")
		title := caution.HStack().Gap(10).Align("center").Kids(
			operatorMark(o, 14),
			caution.Label(o.Name).FontSize(13).Color("$ink"))
		p.body.Add(caution.Panel().H(1).Bg("$edgeSoft"))
		p.body.Add(caution.VStack().Pad(12).Gap(4).Align("stretch").Kids(
			caution.Grid([]caution.GridCol{{Weight: 1, Align: "stretch"}, {Align: "end"}}).ColGap(16).Kids(
				title,
				caution.HStack().Gap(6).Kids(
					caution.Button("Open").OnClick(func() { v.operatorPage(o.ID, v.openSettings) }),
					caution.Button("Edit").OnClick(func() { v.editOperator(o, v.openSettings) }),
					caution.Button("Delete").OnClick(func() { v.deleteOperator(o) }),
				)),
			caution.Label(desc).FontSize(12).Color("$inkFaint").Wrap()))
	}
	p.row("", "Give it a name, a specialty and how much it may do on its own.",
		caution.Button("Add operator").Primary().OnClick(func() {
			v.editOperator(Operator{Agency: agencyWorker, AutoPick: true}, v.openSettings)
		}))
}

func (v *View) editOperator(o Operator, back func()) {
	form, read := v.operatorForm(o)
	errL := caution.Label("").FontSize(12).Color("$stFail")
	save := func() {
		if _, err := v.hub.SaveOperator(read()); err != nil {
			errL.SetText(err.Error())
			return
		}
		back()
	}
	title := "Add operator"
	if o.ID != "" {
		title = "Edit " + o.Name
	}
	v.showDialog(caution.Dialog(title).CardSize(hostFormW+60, 640).Kids(
		caution.Scroll().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16), Bottom: px(64)}).Kids(form),
		errL.Anchor(caution.A{Left: px(20), Right: px(200), Bottom: px(26)}),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(20)}).Kids(
			caution.Button("Cancel").OnClick(back),
			caution.Button("Save").Primary().OnClick(save)),
	))
}

func (v *View) operatorForm(o Operator) (*caution.Node, func() Operator) {
	set := v.hub.Settings()
	const labelW = 110.0
	fieldW := hostFormW - labelW - 12
	lbl := func(s string) *caution.Node { return caution.Label(s).FontSize(13).Color("$inkDim") }
	hint := func(s string) *caution.Node { return caution.Label(s).FontSize(12).Color("$inkFaint").Wrap() }
	topRow := func(label string, n *caution.Node) *caution.Node {
		return caution.HStack().Gap(12).Align("start").Span(2).Kids(
			caution.Panel().W(labelW).H(32).Kids(lbl(label).Anchor(caution.A{Left: px(0), CenterY: px(0)})),
			n.Fill(1))
	}

	name := input(o.Name).Placeholder("A short name, such as Bob")
	specialty := input(o.Specialty).Placeholder("What it is good at, such as Go backends and flaky tests")
	personality := caution.Textarea(o.Personality).Rows(2).OnInput(func(string) {}).Placeholder("How it works and talks, such as terse and careful")
	biases := caution.Textarea(o.Biases).Rows(2).OnInput(func(string) {}).Placeholder("What it leans toward, such as small diffs over rewrites")

	o.Color = cmp.Or(o.Color, operatorColors[0])
	palette := operatorColors
	if !slices.Contains(palette, o.Color) {
		palette = append(slices.Clip(palette), o.Color)
	}
	colors := caution.HStack().Gap(8).Align("center")
	var paintColors, paintIcons func()
	paintColors = func() {
		colors.Clear()
		for _, tok := range palette {
			ring := "$edge"
			if tok == o.Color {
				ring = "$ink"
			}
			colors.Add(caution.Panel().W(26).H(26).Radius(13).Border(ring, 2).Kids(
				caution.Panel().W(18).H(18).Radius(9).Bg(tok).Anchor(caution.A{CenterX: px(0), CenterY: px(0)}),
				caution.Glass().Anchor(fill()).OnPick(func(_, _ float64, _ *caution.Node) {
					o.Color = tok
					paintColors()
					paintIcons()
				})))
		}
	}

	if o.ID == "" {
		o.Icon = cmp.Or(o.Icon, operatorIcons[0].name)
	}
	icons := caution.HStack().Gap(4).Align("center")
	paintIcons = func() {
		icons.Clear()
		for _, c := range operatorIcons {
			on := c.name == o.Icon || o.Icon == "" && c.name == operatorIcons[0].name
			icons.Add(caution.Panel().W(24).H(24).Radius(6).Bg("$panelInset").Border(map[bool]string{true: "$accent", false: "$edgeSoft"}[on], map[bool]float64{true: 2, false: 1}[on]).Kids(
				icon(c.glyph, 14, o.Color).Anchor(caution.A{CenterX: px(0), CenterY: px(0)}),
				caution.Glass().HoverFill("$hover").Anchor(fill()).Tip(c.name).OnPick(func(_, _ float64, _ *caution.Node) {
					o.Icon = c.name
					paintIcons()
				})))
		}
	}
	paintColors()
	paintIcons()

	o.Agency = o.agency()
	agencyCols := make([]caution.GridCol, len(agencyLevels))
	for i := range agencyCols {
		agencyCols[i] = caution.GridCol{Weight: 1, Align: "stretch"}
	}
	agency := caution.Grid(agencyCols).ColGap(8)
	var paintAgency func()
	paintAgency = func() {
		agency.Clear()
		for _, lvl := range agencyLevels {
			on := lvl == o.Agency
			agency.Add(caution.Panel().H(124).Radius(6).Bg("$panelInset").Border(map[bool]string{true: "$accent", false: "$edgeSoft"}[on], map[bool]float64{true: 2, false: 1}[on]).Kids(
				caution.VStack().Gap(4).Align("stretch").Anchor(caution.A{Left: px(10), Right: px(10), Top: px(9)}).Kids(
					caution.Label(agencyNames[lvl]).FontSize(13).Weight(600).Color(map[bool]string{true: "$ink", false: "$inkDim"}[on]),
					caution.Label(agencyHelp[lvl]).FontSize(11).Color("$inkFaint").Wrap()),
				caution.Glass().HoverFill("$hover").Anchor(fill()).OnPick(func(_, _ float64, _ *caution.Node) {
					o.Agency = lvl
					paintAgency()
				})))
		}
	}
	paintAgency()

	autoPick := caution.Checkbox("The dispatcher may pick this operator on its own", o.AutoPick).OnToggle(func(b bool) { o.AutoPick = b })

	provLabels := []string{"Default"}
	for _, pr := range providers {
		provLabels = append(provLabels, providerName(pr))
	}
	provIndex := func() int {
		if i := slices.Index(providers, o.Provider); i >= 0 {
			return i + 1
		}
		return 0
	}
	hostNames, hostLabels := []string{""}, []string{hereTitle}
	for _, c := range set.Hosts {
		hostNames, hostLabels = append(hostNames, c.Name), append(hostLabels, c.Name)
	}
	if o.Host != "" && !slices.Contains(hostNames, o.Host) {
		hostNames, hostLabels = append(hostNames, o.Host), append(hostLabels, o.Host+" (removed)")
	}

	half := (fieldW - 8) / 2
	modelBox, effortBox, accountBox := caution.Panel().W(half).H(32), caution.Panel().W(half).H(32), caution.Panel().W(half).H(32)
	pick := func(box *caution.Node, opts []string, cur string, set func(string)) {
		box.Clear()
		names := append([]string{"Default"}, opts...)
		if cur != "" && !slices.Contains(names, cur) {
			names = append(names, cur)
		}
		box.Add(caution.Select(names, max(0, slices.Index(names, cur))).OnSelect(func(i int) {
			set(map[bool]string{true: "", false: names[i]}[i == 0])
		}).Anchor(fill()))
	}
	var fillEffort func()
	fillModel := func() {
		pick(modelBox, v.hub.models(cmp.Or(o.Provider, "claude")), o.Model, func(m string) {
			o.Model = m
			fillEffort()
		})
		fillEffort()
	}
	fillEffort = func() {
		opts := v.hub.efforts(cmp.Or(o.Provider, "claude"), o.Model)
		if !slices.Contains(opts, o.Effort) {
			o.Effort = ""
		}
		pick(effortBox, opts, o.Effort, func(e string) { o.Effort = e })
	}
	fillAccount := func() {
		var names []string
		for _, a := range set.accounts(o.Host) {
			names = append(names, a.Name)
		}
		pick(accountBox, names, o.Account, func(a string) { o.Account = a })
	}
	fillModel()
	fillAccount()
	prov := caution.Select(provLabels, provIndex()).OnSelect(func(i int) {
		next := ""
		if i > 0 {
			next = providers[i-1]
		}
		if next != o.Provider {
			o.Provider, o.Model, o.Effort = next, "", ""
			fillModel()
		}
	})
	hostSel := caution.Select(hostLabels, max(0, slices.Index(hostNames, o.Host))).OnSelect(func(i int) {
		if hostNames[i] != o.Host {
			o.Host, o.Account = hostNames[i], ""
			fillAccount()
		}
	})
	box := func(n *caution.Node) *caution.Node { return caution.Panel().W(half).H(32).Kids(n.Anchor(fill())) }
	pair := func(a, b *caution.Node) *caution.Node { return caution.HStack().Gap(8).Kids(a, b) }

	form := caution.Grid([]caution.GridCol{{Px: labelW}, {Weight: 1, Align: "stretch"}}).W(hostFormW).ColGap(12).RowGap(8).Kids(
		lbl("Name"), name,
		lbl("Color"), colors,
		lbl("Icon"), icons,
		lbl("Specialty"), specialty,
		topRow("Personality", personality),
		topRow("Biases", biases),
		topRow("Agency", caution.VStack().Gap(4).Align("stretch").Kids(agency,
			hint("Bypass permissions still needs your approval in each session."))),
		lbl(""), caution.VStack().Gap(4).Align("stretch").Kids(autoPick,
			hint("When you name no operator, the dispatcher can choose this one by its specialty and tells you who it chose.")),
		caution.Panel().H(6).Span(2),
		lbl(""), hint("Defaults for its runs. A run can override them. Default uses what a new session would."),
		lbl("Agent"), pair(box(prov), modelBox),
		lbl("Effort"), pair(effortBox, caution.Panel()),
		lbl("Where"), pair(box(hostSel), accountBox),
	)
	read := func() Operator {
		o.Name = strings.TrimSpace(valueOf(name))
		o.Specialty = strings.TrimSpace(valueOf(specialty))
		o.Personality = strings.TrimSpace(valueOf(personality))
		o.Biases = strings.TrimSpace(valueOf(biases))
		return o
	}
	return form, read
}

func (v *View) deleteOperator(o Operator) {
	store := operatorStore(o.ID)
	entries, _ := store.Entries()
	runs, _ := store.Runs()
	label := caution.Label(fmt.Sprintf("Switchboard deletes %s, its %s and its %s. Sessions running as %s stay on the wall as plain sessions.",
		o.Name, entriesLabel(len(entries)), plural(len(runs), "logged run"), o.Name)).FontSize(13).Color("$inkDim").Wrap()
	v.showDialog(caution.Dialog("Delete "+o.Name+"?").CardSize(440, 180).Kids(
		label.Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16)}),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(20)}).Kids(
			caution.Button("Cancel").OnClick(v.openSettings),
			caution.Button("Delete").Primary().OnClick(func() {
				if err := v.hub.DeleteOperator(o.ID); err != nil {
					label.SetText(err.Error())
					label.SetColor("$stFail")
					return
				}
				v.openSettings()
			})),
	))
}

func entriesLabel(n int) string {
	if n == 1 {
		return "1 memory entry"
	}
	return fmt.Sprintf("%d memory entries", n)
}

func kb(n int) string {
	if n < 1024 {
		return fmt.Sprintf("%d bytes", n)
	}
	return strings.Replace(fmt.Sprintf("%.1f KB", float64(n)/1024), ".0 KB", " KB", 1)
}

func (v *View) openOperator(id string) { v.operatorPage(id, v.closeDialog) }

type operatorPage struct {
	v      *View
	id     string
	back   func()
	filter string
	edit   string
	mem    *caution.Node
}

func (v *View) operatorPage(id string, back func()) {
	o, ok := v.hub.Settings().operator(id)
	if !ok {
		back()
		return
	}
	pg := &operatorPage{v: v, id: id, back: back, mem: caution.VStack().Gap(0).Align("stretch")}
	form, read := v.operatorForm(o)
	note := caution.Label("").FontSize(12).Color("$inkDim")
	save := func() {
		saved, err := v.hub.SaveOperator(read())
		if err != nil {
			note.SetText(err.Error())
			note.SetColor("$stFail")
			return
		}
		note.SetText("Saved " + saved.Name + ". New runs use it.")
		note.SetColor("$inkDim")
	}
	body := caution.VStack().Gap(0).Align("stretch").Anchor(caution.A{Left: px(setPad), Right: px(setPad), Top: px(18)})
	body.Kids(
		caution.HStack().Gap(10).Align("center").Kids(
			operatorMark(o, 20),
			caution.Label(o.Name).FontSize(18).Weight(650)),
		caution.Panel().H(8),
		caution.Label("Profile").FontSize(13).Weight(600).Color("$ink"),
		caution.Panel().H(10),
		form,
		pg.mem,
	)
	pg.drawMemory()
	body.Add(caution.Panel().H(24))
	w, h := settingsSize(v.bodySize())
	v.showDialog(caution.Dialog("Operator").CardSize(w, h).Kids(
		caution.Scroll().Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0), Bottom: px(setFootH)}).Kids(body),
		caution.Panel().H(1).Bg("$edgeSoft").Anchor(caution.A{Left: px(0), Right: px(0), Bottom: px(setFootH)}),
		note.Anchor(caution.A{Left: px(20), Right: px(200), Bottom: px(22)}),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(14)}).Kids(
			caution.Button("Done").OnClick(back),
			caution.Button("Save").Primary().OnClick(save)),
	))
}

func (pg *operatorPage) section(title, note string) {
	pg.mem.Add(caution.Panel().H(26))
	pg.mem.Add(caution.Label(title).FontSize(13).Weight(600).Color("$ink"))
	if note != "" {
		pg.mem.Add(caution.Panel().H(4))
		pg.mem.Add(caution.Label(note).FontSize(12).Color("$inkFaint").Wrap())
	}
	pg.mem.Add(caution.Panel().H(8))
}

func (pg *operatorPage) drawMemory() {
	v := pg.v
	o, _ := v.hub.Settings().operator(pg.id)
	store := operatorStore(pg.id)
	all, err := store.Entries()
	pg.mem.Clear()

	used := 0
	var repos []string
	for _, e := range all {
		used += e.Size()
		if e.Scope == opmem.Repo && !slices.Contains(repos, e.Repo) {
			repos = append(repos, e.Repo)
		}
	}
	slices.Sort(repos)
	pg.section("Memory", o.Name+" writes entries while it works and when a session ends. A run loads the general entries and those for its repo.")
	if err != nil {
		pg.mem.Add(caution.Label(err.Error()).FontSize(12).Color("$stFail").Wrap())
	}

	sizeNote := fmt.Sprintf("%s of %s", kb(used), kb(opmem.Cap))
	sizeInk := "$inkDim"
	if used > opmem.Cap {
		sizeNote += ". Over the cap: the next reflection merges and drops entries."
		sizeInk = "$stNeed"
	}
	filters, keys := []string{"All entries", "General"}, []string{"", opmem.General}
	for _, r := range repos {
		filters, keys = append(filters, r), append(keys, r)
	}
	if !slices.Contains(keys, pg.filter) {
		pg.filter = ""
	}
	filter := caution.Select(filters, max(0, slices.Index(keys, pg.filter))).OnSelect(func(i int) {
		pg.filter, pg.edit = keys[i], ""
		pg.drawMemory()
	}).W(setCtrlW)
	pg.mem.Add(caution.Grid([]caution.GridCol{{Weight: 1, Align: "stretch"}, {Align: "end"}}).ColGap(16).Kids(
		caution.HStack().Gap(10).Align("center").Kids(
			caution.Progress(min(1, float64(used)/opmem.Cap)).W(140),
			caution.Label(sizeNote).FontSize(12).Color(sizeInk).Wrap().Fill(1)),
		filter))
	pg.mem.Add(caution.Panel().H(10))

	shown := 0
	for _, e := range slices.Backward(all) {
		switch pg.filter {
		case "":
		case opmem.General:
			if e.Scope != opmem.General {
				continue
			}
		default:
			if e.Repo != pg.filter {
				continue
			}
		}
		shown++
		pg.mem.Add(caution.Panel().H(1).Bg("$edgeSoft"))
		if e.ID == pg.edit {
			pg.mem.Add(pg.entryEditor(store, e))
		} else {
			pg.mem.Add(pg.entryRow(store, e))
		}
	}
	if shown == 0 {
		msg := "No memory yet."
		if len(all) > 0 {
			msg = "No entries match."
		}
		pg.mem.Add(caution.Label(msg).FontSize(12).Color("$inkFaint"))
	}

	pg.runs(store)
}

func (pg *operatorPage) entryRow(store opmem.Store, e opmem.Entry) *caution.Node {
	meta := entryWhere(e) + " · updated " + e.Updated.Local().Format("Jan 2 2006") + " · " + kb(e.Size())
	if e.Recalls > 0 {
		meta += " · " + plural(e.Recalls, "recall")
	}
	return caution.VStack().Pad(12).Gap(6).Align("stretch").Kids(
		caution.Grid([]caution.GridCol{{Weight: 1, Align: "stretch"}, {Align: "end"}}).ColGap(16).Kids(
			caution.Label(meta).FontSize(11).Color("$inkFaint"),
			caution.HStack().Gap(6).Kids(
				caution.Button("Edit").OnClick(func() {
					pg.edit = e.ID
					pg.drawMemory()
				}),
				caution.Button("Delete").OnClick(func() {
					if err := store.Delete(e.ID); err != nil {
						pg.mem.Add(caution.Label(err.Error()).FontSize(12).Color("$stFail"))
						return
					}
					pg.drawMemory()
				}))),
		caution.Label(e.Body).FontSize(13).Color("$ink").Wrap().Selectable())
}

func (pg *operatorPage) entryEditor(store opmem.Store, e opmem.Entry) *caution.Node {
	text := caution.Textarea(e.Body).Rows(4).OnInput(func(string) {})
	repo := input(e.Repo).Placeholder("Repo, such as github.com/you/app")
	scopes := []string{"General", "One repo"}
	scope := 0
	if e.Scope == opmem.Repo {
		scope = 1
	}
	scopeSel := caution.Select(scopes, scope).OnSelect(func(i int) { scope = i }).W(140)
	errL := caution.Label("").FontSize(12).Color("$stFail")
	save := func() {
		e.Body = valueOf(text)
		e.Scope, e.Repo = opmem.General, ""
		if scope == 1 {
			e.Scope, e.Repo = opmem.Repo, strings.TrimSpace(valueOf(repo))
		}
		if _, err := store.Put(e); err != nil {
			errL.SetText(err.Error())
			return
		}
		pg.edit = ""
		pg.drawMemory()
	}
	return caution.VStack().Pad(12).Gap(8).Align("stretch").Kids(
		text,
		caution.HStack().Gap(8).Align("center").Kids(scopeSel, repo.Fill(1),
			caution.Button("Cancel").OnClick(func() {
				pg.edit = ""
				pg.drawMemory()
			}),
			caution.Button("Save").Primary().OnClick(save)),
		errL)
}

const runsShown = 50

func (pg *operatorPage) runs(store opmem.Store) {
	v := pg.v
	runs, err := store.Runs()
	note := "One line per run, newest first. Open goes to sessions still on the wall."
	if len(runs) > runsShown {
		note = fmt.Sprintf("The last %d of %d runs, newest first. Open goes to sessions still on the wall.", runsShown, len(runs))
	}
	pg.section("Runs", note)
	if err != nil {
		pg.mem.Add(caution.Label(err.Error()).FontSize(12).Color("$stFail").Wrap())
	}
	if len(runs) == 0 {
		pg.mem.Add(caution.Label("No runs yet.").FontSize(12).Color("$inkFaint"))
		return
	}
	live := map[string]*Agent{}
	for _, a := range v.hub.Agents() {
		live[a.Snapshot().Meta.ID] = a
	}
	for i, r := range slices.Backward(runs) {
		if i < len(runs)-runsShown {
			break
		}
		open := caution.Panel().W(1).H(26)
		if a := live[r.Session]; a != nil {
			open = caution.Button("Open").OnClick(func() {
				v.closeDialog()
				v.openFocus(a)
			})
		}
		pg.mem.Add(caution.Panel().H(1).Bg("$edgeSoft"))
		pg.mem.Add(caution.VStack().Pad(10).Gap(0).Align("stretch").Kids(
			caution.Grid([]caution.GridCol{{Weight: 1, Align: "stretch"}, {Align: "end"}}).ColGap(16).Kids(
				caution.Label(r.Line()).FontSize(12).Color("$inkDim").Wrap(), open)))
	}
}
