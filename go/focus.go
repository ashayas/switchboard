package main

import (
	"fmt"
	"slices"
	"strings"
	"time"

	caution "github.com/nullentropy/caution"

	"switchboard/opmem"
	"switchboard/platform"
	"switchboard/widget"
)

type shown struct {
	rev    int
	gutter *caution.Node
	body   *caution.Node
	mark   *stateMark
	timer  *caution.Node
	start  time.Time
	end    time.Time
	detail *caution.Node
	open   bool
	sum    *caution.Node
	stat   *caution.Node
	hit    *caution.Node
	isDiff bool
	run    *toolRun
	idx    int
	wid    string
	drawn  time.Time
	due    bool
	at     time.Time
	tip    string
	text   *caution.Node
	spans  []caution.Span
}

type focusView struct {
	v *View
	a *Agent

	node, title, stateL, sub, list, scroll, card, activity, clock, statusBar, bar, composer *caution.Node
	feed, more                                                                              *caution.Node
	note, noteBar                                                                           *caution.Node
	pend                                                                                    *caution.Node
	icon                                                                                    *stateMark
	modeBox, agentChip, effortBox                                                           *caution.Node
	modeKey                                                                                 string
	finish                                                                                  *caution.Node
	finishCLI                                                                               string
	allowedModes                                                                            []string
	head, mem                                                                               *caution.Node
	top, row, titleRow, ends, back                                                          *caution.Node
	topW                                                                                    float64
	titleText, stateText                                                                    string
	op                                                                                      *opSlot
	tray                                                                                    *tray
	flags                                                                                   *flagRow
	chg                                                                                     *changesPane
	term                                                                                    *termPane
	web                                                                                     *browserPane

	shown      []shown
	from       int
	earlier    []chunk
	opened     bool
	run        *toolRun
	state      State
	pendKey    string
	asked      string
	askDlg     *caution.Node
	turnFrom   time.Time
	cost       string
	asks       []userRow
	mention    *mentions
	ctxUsed    int
	ctxWindow  int
	activityFX glint
	busy       *busyAnim
	cleared    int
	agentKey   string
	queued     string
	editing    int
	work       *caution.Node
	workKey    string
	workTimers []workTimer
	workSteps  []*caution.Node
	stateBox   *caution.Node
	stateHit   bool
	subsOK     bool
	cmdCut     bool
	expanded   string
	memGen     int64
	memOp      string
	memLoaded  bool
	memOpen    bool
	memList    []opmem.Entry
	archived   bool
	subv       *subView
	host       *subView
	newAt      int
	newLine    *caution.Node
	viewing    bool
	find       *findBar
}

type workTimer struct {
	start time.Time
	label *caution.Node
}

type userRow struct {
	row  *caution.Node
	text string
	n    int
	done bool
}

type chunk struct {
	node   *caution.Node
	lo, hi int
}

const (
	openWindow  = 100
	earlierStep = 200
)

func (v *View) openFocus(a *Agent) {
	if v.showFocus(a) && a.Snapshot().State != NeedsYou {
		v.focus.composer.Focus()
	}
}

func (v *View) showFocus(a *Agent) bool {
	if v.focus != nil {
		if v.focus.a == a {
			return false
		}
		v.focus.cancelEdit()
		v.focus.keepDraft()
		v.focus.web.stop()
		v.focus.depart()
		v.focus.node.Remove()
		v.focus = nil
	}
	v.closeDialog()
	v.setCompact(true)
	f := &focusView{v: v, a: a, state: -1, newAt: -1, archived: v.hub.isArchived(a)}
	f.build()
	v.focus = f
	v.syncMenus()
	if v.shell == nil {
		v.buildShell()
	}
	v.holder.Add(f.node)
	if v.shell.Parent() == nil {
		v.body.Add(v.shell)
	}
	caretToEnd(f.composer)
	v.layoutRail()
	f.arrive()
	f.update(a.Snapshot())
	f.measureHead()
	v.syncIdle()
	return true
}

func (v *View) closeFocus() {
	if v.focus == nil {
		return
	}
	v.closeDialog()
	v.focus.cancelEdit()
	v.focus.keepDraft()
	v.focus.web.stop()
	v.focus.depart()
	back := v.focus.archived
	v.focus.node.Remove()
	v.shell.Remove()
	v.focus = nil
	v.syncMenus()
	v.setCompact(false)
	v.syncIdle()
	if back && !v.archivedOpen() {
		v.openArchived()
	}
}

func (v *View) setCompact(on bool) {
	v.slim = on
	if v.uiHeadOn {
		v.uiPark.H(v.headerH(on))
		return
	}
	v.header.H(v.headerH(on))
	v.fitHeader()
}

func (f *focusView) showAgent(s Snapshot) {
	line := providerName(s.Meta.Provider)
	if s.Meta.Model != "" {
		line += " · " + s.Meta.Model
	}
	effort := s.effort()
	if effort != "" {
		line += " · " + effort + " effort"
	}
	glyph, ink := sessionGlyph(f.v.set, s.Meta, "$inkFaint")
	key := line + "|" + glyph + "|" + ink
	if key == f.agentKey {
		return
	}
	f.agentKey = key
	c := inkChip(line, glyph, ink)
	f.agentChip.Clear()
	f.agentChip.W(textW(line, 11, false) + 30).Add(c)

	f.effortBox.Clear()
	opts := f.v.hub.efforts(s.Meta.Provider, s.Meta.Model)
	if opts == nil {
		f.effortBox.W(0)
		return
	}
	names, cur := effortChoices(opts, effort)
	items := make([]caution.ContextItem, len(names))
	for i, n := range names {
		items[i] = caution.ContextItem{Title: n, Checked: i == cur, OnPick: func() {
			if slices.Contains(opts, n) {
				go f.a.SetEffort(n)
			}
		}}
	}
	chip := menuChip(icBrain, names[cur], "Reasoning effort", items)
	f.effortBox.W(propW(chip)).Add(chip)
}

func (f *focusView) showMode(mode string) {
	key := mode + "|" + strings.Join(f.allowedModes, ",")
	if key == f.modeKey {
		return
	}
	f.modeKey = key
	if f.a.Snapshot().Meta.About != nil {
		f.modeBox.Clear().W(0)
		return
	}
	cur := indexOf(modes, mode)
	items := make([]caution.ContextItem, len(modes))
	for i, m := range modes {
		items[i] = caution.ContextItem{Title: modeLabels[i], Checked: i == cur,
			Disabled: f.allowedModes != nil && !slices.Contains(f.allowedModes, m),
			OnPick:   func() { f.pickMode(m) }}
	}
	c := menuChip(icHand, modeLabels[cur], "Permission mode", items)
	f.modeBox.Clear()
	f.modeBox.W(propW(c)).Add(c)
}

func (f *focusView) loadAllowedModes() {
	if f.v.s == nil {
		return
	}
	m := f.a.Snapshot().Meta
	go func() {
		allowed := f.v.hub.allowedModes(m.Host, m.Cwd, m.Repo)
		f.v.s.Update(func() {
			f.allowedModes = allowed
			f.showMode(f.a.Snapshot().Meta.Mode)
			f.fitHead()
		})
	}()
}

func menuChip(glyph, text, tip string, items []caution.ContextItem) *caution.Node {
	return caution.Panel().W(textW(text, 11, false)+30).H(22).Bg("$panelAlt").Radius(5).Border("$edgeSoft", 1).
		Tip(tip).PopMenu(items...).Kids(
		icon(glyph, 11, "$inkFaint").Anchor(caution.A{Left: px(7), CenterY: px(0)}),
		caution.Label(text).FontSize(11).Weight(550).Color("$inkDim").SingleLine().Anchor(caution.A{Left: px(22), CenterY: px(0)}))
}

func effortChoices(opts []string, effort string) ([]string, int) {
	if cur := slices.Index(opts, effort); cur >= 0 {
		return opts, cur
	}
	return append([]string{"Default"}, opts...), 0
}

func (f *focusView) build() {
	a := f.a
	snap := a.Snapshot()
	f.title = caution.Label("").FontSize(15).Weight(650)
	f.stateL = caution.Label("").FontSize(12).Weight(550).Anchor(caution.A{Left: px(0), CenterY: px(0)})
	f.stateBox = caution.Panel().H(18).Kids(f.stateL)
	f.sub = caution.Label("").FontSize(12).Color("$inkFaint")
	f.modeBox = caution.Panel().H(22)
	f.showMode(snap.Meta.Mode)
	f.loadAllowedModes()

	f.icon = newMark(f.v.set, f.v.later(), stateIcon(snap.State), 16, "$stWork")
	f.agentChip = caution.Panel().H(20)
	f.effortBox = caution.Panel().H(22)
	f.showAgent(snap)
	f.chg = newChangesPane(f)
	f.finish = caution.Panel().H(28).W(0).Clips().Radius(7).Bg("$panelAlt").Border("$edgeSoft", 1)
	f.loadFinish()
	f.term = newTermPane(f)
	f.web = newBrowserPane(f)
	f.flags = newFlagRow()
	f.op = newOpSlot(12, 20)
	f.mem = caution.Panel().Dock("top").H(0).Bg("$panelAlt").Clips()
	f.find = newFindBar(f)
	f.titleRow = f.op.after(f.title)
	f.row = caution.HStack().Gap(headRowGap).Align("center").Kids(f.icon.box, f.titleRow, f.agentChip, f.stateBox, f.flags.box)
	f.ends = caution.HStack().Gap(headEndGap).Align("center").Anchor(caution.A{Right: px(headEdge), CenterY: px(0)}).Kids(f.headEnds(snap)...)
	f.head = caution.VStack().Gap(3).Clips().Context(f.v.sessionMenu(a)...).Kids(f.row, f.sub)
	f.back = caution.HStack().Gap(8).Align("center").Anchor(caution.A{Left: px(headEdge), CenterY: px(0)}).Kids(
		iconButton(icBack, "All sessions (Esc)", f.v.closeFocus))
	f.top = caution.Panel().Dock("top").H(56).Bg("$titlebar").Kids(
		f.back,
		f.head,
		f.ends,
	)
	f.fitHead()

	f.feed = caution.VStack().Pad(28).Align("stretch")
	f.pend = caution.VStack().Gap(16).Align("stretch")
	f.scroll = caution.Scroll().StickBottom().NoFade().Kids(
		caution.VStack().Align("stretch").Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)}).Kids(f.feed, f.pend))

	f.card = caution.Panel().Dock("bottom").H(0).Bg("$needBg").Clips()
	f.work = caution.Panel().Dock("bottom").H(0).Bg("$panelAlt").Clips()

	f.activity = caution.Label("").FontSize(12).Mono().Color("$inkDim").
		Anchor(caution.A{Left: px(0), Right: px(0), CenterY: px(0)})
	f.activityFX.n = f.activity
	f.clock = caution.Label("").FontSize(12).Color("$inkFaint")
	actBox := caution.Panel().Fill(1).H(30).Clips().Kids(f.activity)
	f.busy = newBusy(f, actBox)
	f.statusBar = caution.Panel().Dock("bottom").H(30).Bg("$panelAlt").Clips().Kids(
		caution.HStack().Gap(20).Align("center").Anchor(caution.A{Left: px(24), Right: px(24), CenterY: px(0)}).Kids(
			actBox,
			hints([][2]string{{"Esc", "leave the message box"}, {"J K", "switch"}, {"Esc Esc", "all sessions"}}), f.clock))

	draft := f.v.hub.Draft(a)
	f.composer = caution.Textarea(draft.Text).Placeholder(f.hint()).Rows(2).MaxRows(4).EnterSends().
		Anchor(caution.A{Left: px(20), Right: px(120), Top: px(14), Bottom: px(14)})
	f.mention = newMentions(f)
	f.composer.OnInput(func(s string) {
		f.say("")
		f.mention.input(s)
		f.keepDraft()
	})
	f.composer.OnTab(f.mention.tab)
	f.composer.OnSubmit(f.submit)
	f.composer.OnLargePaste(f.v.largePaste(a))
	f.tray = newTray(f.v, "$panel")
	f.tray.imgs = draft.Images
	f.tray.draw()
	f.tray.onChange = f.keepDraft
	f.note = caution.Label("").FontSize(12).Color("$stNeed").Anchor(caution.A{Left: px(24), Right: px(24), CenterY: px(0)})
	f.noteBar = caution.Panel().Dock("bottom").H(0).Bg("$panel").Clips().Kids(f.note)
	compose := caution.Panel().Dock("bottom").H(81).Bg("$panel").Kids(
		f.composer,
		caution.Button("Send").Primary().W(84).Anchor(caution.A{Right: px(20), CenterY: px(0)}).
			OnClick(func() { f.send(valueOf(f.composer)) }),
	)
	f.composer.OnHeight(func(h float64) { compose.H(h + 28) })
	if f.archived {
		compose = caution.Panel().Dock("bottom").H(56).Bg("$panel").Kids(
			caution.Label("This session is archived. Restore it to send it a message.").FontSize(13).Color("$inkDim").
				Anchor(caution.A{Left: px(24), Right: px(24), CenterY: px(0)}))
	}

	dock := caution.DockPanel().Anchor(fill()).Kids(
		f.top,
		caution.Panel().Dock("top").H(1).Bg("$edgeSoft"),
		f.mem,
		f.find.box,
		compose,
		f.tray.box,
		f.mention.panel,
		f.noteBar,
		caution.Panel().Dock("bottom").H(1).Bg("$edgeSoft"),
		f.statusBar,
		f.work,
		f.card,
		f.scroll,
	)
	f.node = caution.Panel().Bg("$bg").Anchor(fill()).Kids(dock)
}

func (f *focusView) headEnds(snap Snapshot) []*caution.Node {
	a := f.a
	if f.archived {
		return []*caution.Node{f.chg.chip,
			caution.Button("Restore").Primary().W(labelW("Restore", 13, 600) + 32).Tip("Put it back on the wall").OnClick(func() { go f.v.hub.Restore(a) }),
			caution.Button("Remove…").W(labelW("Remove…", 13, 600) + 32).OnClick(func() { f.v.confirmRemove(a) }),
		}
	}
	ends := append(f.talkHeader(snap),
		f.chg.chip,
		f.finish,
		f.term.chip,
		f.web.chip,
		f.effortBox,
		f.modeBox,
		iconButton(icPause, "Interrupt the turn ("+platform.ModLabel+".)", a.Interrupt),
	)
	if a == f.v.hub.Dispatcher {
		return ends
	}
	return append(ends,
		iconButton(icArchive, "Archive…", func() { f.v.archiveSession(a) }),
		iconButton(icPower, "End session…", func() { f.v.confirmEnd(a) }),
	)
}

func (f *focusView) keepDraft() {
	if f.archived {
		return
	}
	if f.editing == 0 {
		f.v.hub.SetDraft(f.a, Draft{Text: valueOf(f.composer), Images: f.tray.imgs})
	}
}

func (f *focusView) restoreDraft() {
	f.composer.SetValueNow(f.v.hub.Draft(f.a).Text)
}

func (f *focusView) submit(s string) {
	if !f.mention.exact(s) && f.mention.tab(false, s, -1) {
		return
	}
	f.send(s)
}

func (f *focusView) send(text string) {
	if f.editing != 0 {
		f.saveEdit(text)
		return
	}
	if strings.TrimSpace(text) == "" && len(f.tray.imgs) == 0 {
		return
	}
	f.composer.ClearValue()
	f.mention.input("")
	f.keepDraft()
	if w := strings.Fields(text); len(w) > 0 && w[0] == "/clear" && f.a != f.v.hub.Dispatcher {
		f.say("/clear is only available in the dispatcher.")
		return
	}
	f.say("")
	f.dropNew()
	imgs := f.tray.take()
	go f.a.SendImages(text, imgs)
}

func (f *focusView) edit(id int) {
	var text string
	var ok bool
	if f.editing != 0 && f.editing != id {
		text, ok = f.a.SwitchEdit(f.editing, id)
		if !ok {
			f.editing = 0
			f.restoreDraft()
			return
		}
	} else {
		f.keepDraft()
		text, ok = f.a.BeginEdit(id)
		if !ok {
			return
		}
	}
	f.editing = id
	f.composer.SetValueNow(text)
	f.composer.Focus()
	f.say("Editing a pending message. Enter saves it, Esc cancels.")
}

func (f *focusView) editNewest() {
	if q := f.a.Snapshot().Queued; len(q) > 0 {
		f.edit(q[len(q)-1].ID)
	}
}

func (f *focusView) saveEdit(text string) {
	id := f.editing
	f.editing = 0
	f.restoreDraft()
	f.say("")
	go f.a.EndEdit(id, text, true)
}

func (f *focusView) cancelEdit() {
	if f.editing == 0 {
		return
	}
	id := f.editing
	f.editing = 0
	f.restoreDraft()
	f.say("")
	go f.a.EndEdit(id, "", false)
}

func (f *focusView) sendNow() {
	text := valueOf(f.composer)
	if f.editing != 0 {
		id := f.editing
		f.editing = 0
		f.restoreDraft()
		f.say("")
		go func() {
			f.a.EndEdit(id, text, true)
			f.a.SendNow("")
		}()
		return
	}
	f.composer.ClearValue()
	f.mention.input("")
	f.say("")
	f.dropNew()
	imgs := f.tray.take()
	f.keepDraft()
	go f.a.SendNowImages(text, imgs)
}

func queuedNote(st State) string {
	switch st {
	case Working, Starting:
		return "Not delivered yet. It reaches the agent when this turn ends."
	case NeedsYou:
		return "Not delivered yet. It reaches the agent when this turn ends, or with your next message."
	case Failed, Ended, Interrupted, Waiting:
		return "Not delivered yet. It goes with your next message, or press Send now."
	}
	return "Not delivered yet. It goes when you finish editing."
}

func (f *focusView) showQueued(qs []Queued, st State) {
	key := fmt.Sprint(qs, queuedNote(st))
	if key == f.queued {
		return
	}
	f.queued = key
	if f.editing != 0 && !slices.ContainsFunc(qs, func(q Queued) bool { return q.ID == f.editing }) {
		f.editing = 0
		f.say("")
	}
	f.pend.Clear()
	f.pend.Pad(map[bool]float64{true: 0, false: 28}[len(qs) == 0])
	for _, q := range qs {
		id := q.ID
		who, text := "You", q.Text
		switch q.From {
		case "dispatcher":
			who = "Dispatcher"
		case "switchboard":
			who, text = "Switchboard", strings.TrimSpace(strings.TrimPrefix(text, "[switchboard]"))
		case "widget":
			text = widget.EventLabel(q.Text)
		default:
			if strings.HasPrefix(q.From, "script:") {
				who = "Script"
			} else if strings.HasPrefix(q.From, sessionOrigin) {
				who = "Session"
			}
		}
		var actions *caution.Node
		if q.From == "widget" {
			actions = caution.HStack().Gap(6).Align("center").Kids(
				caution.Button("Clear").Tip("Drop it; the widget can be answered again").OnClick(func() { go f.a.ClearQueued(id) }),
				caution.Button("Send now").Tip("Interrupt the turn and deliver pending messages now ("+platform.ShiftLabel+platform.ModLabel+"E)").OnClick(func() { go f.a.SendNow("") }))
		} else if q.Editing {
			actions = caution.HStack().Gap(6).Align("center").Kids(
				caution.Label("Editing in the message box").FontSize(12).Color("$inkFaint"),
				caution.Button("Cancel").Tip("Keep the original text (Esc)").OnClick(f.cancelEdit))
		} else {
			actions = caution.HStack().Gap(6).Align("center").Kids(
				caution.Button("Edit").Tip("Change it before it is delivered ("+platform.ModLabel+"E edits the newest)").OnClick(func() { f.edit(id) }),
				caution.Button("Clear").Tip("Drop it without delivering it").OnClick(func() { go f.a.ClearQueued(id) }),
				caution.Button("Send now").Tip("Interrupt the turn and deliver pending messages now ("+platform.ShiftLabel+platform.ModLabel+"E)").OnClick(func() { go f.a.SendNow("") }))
		}
		content := caution.VStack().Gap(8).Fill(1).Align("stretch")
		if len(q.Images) > 0 {
			content.Add(thumbs(q.Images))
		}
		f.pend.Add(caution.HStack().Gap(12).Kids(
			caution.VStack().Gap(3).W(72).Kids(
				caution.Label(who).FontSize(12).Weight(600).Color("$inkDim"),
				caution.Label("Pending").FontSize(11).Weight(600).Color("$stNeed")),
			content.Kids(
				caution.RichText(caution.Span{Text: text}).FontSize(14).Italic().Color("$inkDim").Selectable(),
				caution.Label(queuedNote(st)).FontSize(12).Color("$inkFaint"),
				actions),
		))
	}
}

func (f *focusView) say(text string) {
	f.note.SetText(text)
	f.noteBar.H(map[bool]float64{true: 0, false: 28}[text == ""])
}

func (f *focusView) update(s Snapshot) {
	tok := "$" + stateToken(s.State)
	f.title.SetText(s.Meta.Title)
	f.titleText = s.Meta.Title
	f.stateL.SetText(s.State.String()).SetColor(tok)
	if s.State == Background {
		f.stateL.SetText(waitingOn(s.Subs))
	}
	f.subsOK = subsViewable(s.Meta)
	f.showStateHit(s)
	f.icon.set(f.v.set, stateIcon(s.State), tok)
	where := shortPathOn(s.Meta.Host, s.Meta.Cwd)
	if h := tileHost(s.Meta); h != "" {
		where = h + ": " + where
	}
	if s.Branch != "" {
		where += "  ·  " + s.Branch
	}
	if s.Meta.Goal != "" {
		where = s.Meta.Goal + "  ·  " + where
	}
	f.sub.SetText(where)
	if f.a != f.v.hub.Dispatcher {
		f.op.show(f.v, s.Meta.Operator)
		f.loadMemory(s)
	}
	f.flags.set(f.v.hub.sessionFlags(f.a, s, false))
	f.showAgent(s)
	f.showMode(s.Meta.Mode)
	f.fitHead()
	f.turnFrom, f.cost = s.TurnFrom, shownCost(s)
	f.ctxUsed, f.ctxWindow = s.CtxUsed, s.CtxWindow

	act := s.Activity
	switch {
	case f.archived:
		act = "Archived " + agoLabel(s.Meta.Archived, time.Now()) + ". Restore puts it back on the wall."
	case s.State == Failed:
		act = oneLine(s.Err)
	case act == "" && s.State == Done:
		act = stateWords["done"]
	case s.State == Background:
		act = waitingOn(s.Subs) + ". Each one wakes it when it finishes; a message reaches it now."
	case s.State == Interrupted && s.Meta.Last == "background":
		act = "Its background work stopped when Switchboard quit. Sending a message picks it up again."
	case s.State == Interrupted:
		act = "Switchboard quit in the middle of its turn. Sending a message picks it up again."
	case s.State == Waiting:
		act = stateWords["wait"] + ", resumes " + resumeLabel(s.Meta.ResumeAt, clock()) + ". Sending a message resumes it now."
	case act == "" && s.State == Ended:
		act = "The session ended. Sending a message picks the conversation up again."
	case s.State == NeedsYou:
		act = "Waiting for you"
	}
	f.activity.SetText(act)
	f.activityFX.set(f.v.set, act, 12, true, thinking(s))
	f.busy.set(s)
	f.activity.SetColor(map[bool]string{true: tok, false: "$inkDim"}[s.State == NeedsYou || s.State == Failed || s.State == Interrupted || s.State == Waiting || s.State == Background])
	f.showWork(s.Subs)
	f.syncFeed(s)
	f.keepSeen(s.Entries)
	f.markRestores(s.Meta.Checkpoints)

	f.showQueued(s.Queued, s.State)

	key := ""
	if len(s.Pending) > 0 {
		key = s.Pending[0].ReqID
	}
	if s.State != f.state || key != f.pendKey {
		f.state = s.State
		f.pendKey = key
		f.buildCard(s)
		f.restyle()
		if s.State == NeedsYou {
			f.statusBar.H(0)
		} else {
			f.statusBar.H(30)
		}
	}
	f.tickClock()
}

func (f *focusView) syncFeed(s Snapshot) {
	if f.opened && s.Cleared != f.cleared {
		f.newLine, f.newAt = nil, -1
	}
	if !f.opened || s.Cleared != f.cleared {
		f.opened, f.cleared = true, s.Cleared
		f.startFeed(s.Entries)
	}
	for i, e := range s.Entries {
		if i >= len(f.shown) {
			f.shown = append(f.shown, f.addEntry(s.Entries, i))
			continue
		}
		if f.shown[i].built() && f.shown[i].rev != e.Rev {
			f.refreshEntry(&f.shown[i], e)
		}
	}
	if f.find != nil {
		f.find.refresh()
	}
}

func (sh *shown) built() bool { return sh.body != nil }

func runStart(es []Entry, i int) int {
	i = max(i, 0)
	for i > 0 && es[i].Kind == EntryTool && es[i-1].Kind == EntryTool {
		i--
	}
	return i
}

func (f *focusView) startFeed(es []Entry) {
	f.feed.Clear()
	f.more = caution.VStack().Align("stretch")
	f.list = caution.VStack().Gap(16).Align("stretch")
	f.from = runStart(es, len(es)-openWindow)
	f.shown, f.run, f.asks, f.earlier = make([]shown, f.from), nil, nil, nil
	for hi := f.from; hi > 0; {
		lo := runStart(es, hi-earlierStep)
		f.earlier = append(f.earlier, chunk{node: caution.VStack().Gap(16).Align("stretch"), lo: lo, hi: hi})
		hi = lo
	}
	f.feed.Add(f.more)
	for i := len(f.earlier) - 1; i >= 0; i-- {
		f.feed.Add(f.earlier[i].node)
	}
	f.feed.Add(f.list)
	f.drawMore()
}

func (f *focusView) drawMore() {
	f.more.Clear()
	if f.from == 0 {
		return
	}
	label := fmt.Sprintf("Show %d earlier", f.from-f.earlier[0].lo)
	f.more.Kids(
		caution.HStack().Kids(caution.Button(label).Tip(fmt.Sprintf("%d earlier entries are not shown", f.from)).OnClick(f.showEarlier)),
		caution.Panel().H(16))
}

func (f *focusView) showEarlier() {
	if len(f.earlier) == 0 {
		return
	}
	c := f.earlier[0]
	f.earlier = f.earlier[1:]
	snap := f.a.Snapshot()
	es := snap.Entries
	if snap.Cleared != f.cleared || c.hi > len(es) {
		return
	}
	recent, run := f.list, f.run
	f.list, f.run = c.node, nil
	for i := c.lo; i < c.hi; i++ {
		f.shown[i] = f.addEntry(es, i)
	}
	if f.run != nil {
		f.fold(f.run)
	}
	f.list, f.run = recent, run
	end := caution.Panel().H(16)
	c.node.Add(end)
	end.Reveal()
	f.from = c.lo
	f.drawMore()
	f.markRestores(snap.Meta.Checkpoints)
}

func (f *focusView) markRestores(cps []string) {
	for k := range f.asks {
		u := &f.asks[k]
		if u.done || u.n >= len(cps) {
			continue
		}
		u.done = true
		if cps[u.n] == "" {
			continue
		}
		n, text := u.n, u.text
		u.row.Add(caution.Panel().W(28).H(20).Kids(
			icon(icRetry, 13, "$inkFaint").Anchor(caution.A{CenterX: px(0), CenterY: px(0)}),
			caution.Glass().HoverFill("$hover").Anchor(fill()).Tip("Restore files to before this message").
				OnPick(func(_, _ float64, _ *caution.Node) { f.confirmRestore(n, text) }),
		))
	}
}

func (f *focusView) showWork(subs []Sub) {
	shape := slices.Clone(subs)
	for i := range shape {
		shape[i].Activity = ""
	}
	key := fmt.Sprint(shape)
	if key == f.workKey {
		for i, s := range subs {
			f.workSteps[i].SetText(workStep(s))
		}
		return
	}
	f.workKey = key
	f.work.Clear()
	f.workTimers, f.workSteps = nil, nil
	if len(subs) == 0 {
		f.work.H(0)
		return
	}
	rows := caution.VStack().Gap(4).Align("stretch").Anchor(caution.A{Left: px(24), Right: px(24), Top: px(8)})
	for _, s := range subs {
		color, kind := "$stWork", "Helper"
		if s.BG {
			color, kind = "$stBg", map[string]string{"agent": "Agent", "command": "Command", "monitor": "Monitor"}[s.Kind]
		}
		step := caution.Label(workStep(s)).FontSize(12).Mono().Color("$inkDim").Anchor(caution.A{Left: px(0), Right: px(0), CenterY: px(0)})
		f.workSteps = append(f.workSteps, step)
		timer := caution.Label(elapsed(time.Since(s.Start))).FontSize(12).Color("$inkFaint")
		f.workTimers = append(f.workTimers, workTimer{s.Start, timer})
		line := caution.HStack().Gap(10).Align("center").H(20).Anchor(fill()).Kids(
			caution.Label(kind).FontSize(11).Weight(650).Color(color).W(64),
			caution.Label(clip(s.Desc, 60)).FontSize(12).Color("$ink"),
			caution.Panel().Fill(1).H(20).Clips().Kids(step),
			timer,
		)
		row := caution.Panel().H(20).Kids(line)
		if f.subsOK {
			s := s
			row.Add(caution.Glass().HoverFill("$hover").Anchor(fill()).Tip("Open it").
				OnPick(func(_, _ float64, _ *caution.Node) { f.openSub(s) }))
		}
		rows.Add(row)
	}
	f.work.Kids(caution.Panel().H(1).Bg("$edgeSoft").Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)}), rows)
	f.work.H(16 + 24*float64(len(subs)))
}

func (f *focusView) showStateHit(s Snapshot) {
	text := s.State.String()
	if s.State == Background {
		text = waitingOn(s.Subs)
	}
	f.stateText = text
	hit := s.State == Background && len(s.Subs) > 0 && f.subsOK
	if hit == f.stateHit {
		return
	}
	f.stateHit = hit
	f.stateBox.Clear()
	f.stateBox.Add(f.stateL)
	if hit {
		f.stateBox.Add(caution.Glass().HoverFill("$hover").Anchor(fill()).Tip("Show what it is doing").
			OnPick(func(_, _ float64, _ *caution.Node) { f.v.openSubs(f.a, "") }))
	}
}

func workStep(s Sub) string {
	if s.Activity == "" {
		return ""
	}
	return plainActivity(s.Activity)
}

func (sh *shown) tickTimer() {
	if sh.timer == nil || sh.start.IsZero() {
		return
	}
	switch {
	case sh.end.IsZero():
		sh.timer.SetText(elapsed(time.Since(sh.start)))
	case sh.end.Sub(sh.start) >= 3*time.Second:
		sh.timer.SetText(elapsed(sh.end.Sub(sh.start)))
	default:
		sh.timer.SetText("")
	}
}

func toolName(t string) string {
	if strings.HasPrefix(t, "mcp__") {
		if i := strings.LastIndex(t, "__"); i > 4 {
			t = t[i+2:]
		}
	}
	if textW(t, 12, false) <= 58 {
		return t
	}
	r := []rune(t)
	for len(r) > 2 && textW(string(r)+"…", 12, false) > 58 {
		r = r[:len(r)-1]
	}
	return string(r) + "…"
}

func (f *focusView) tickClock() {
	now := time.Now()
	for i := range f.shown {
		f.shown[i].stampTip(now)
		if f.shown[i].end.IsZero() {
			f.shown[i].tickTimer()
		}
	}
	for _, w := range f.workTimers {
		w.label.SetText(elapsed(time.Since(w.start)))
	}
	var parts []string
	if (f.state == Working || f.state == Starting || f.state == NeedsYou) && !f.turnFrom.IsZero() {
		parts = append(parts, elapsed(time.Since(f.turnFrom)))
	}
	if c := ctxText(f.ctxUsed, f.ctxWindow); c != "" {
		parts = append(parts, c)
	}
	if f.cost != "" {
		parts = append(parts, f.cost)
	}
	f.clock.SetText(strings.Join(parts, "  ·  "))
}

type toolRun struct {
	node, head, headL, body *caution.Node
	tools                   []string
	failed, folded          bool
}

func (f *focusView) addEntry(es []Entry, i int) shown {
	e := es[i]
	if e.Kind == EntryTool {
		return f.addTool(e, i)
	}
	if f.run != nil {
		f.fold(f.run)
		f.run = nil
	}
	if e.Kind == EntryWidget {
		return f.addWidget(e, i)
	}
	gutter := caution.Label("").FontSize(12).Weight(600).W(72)
	body := caution.VStack().Gap(4).Fill(1).Align("stretch")
	f.newBefore(i)
	switch e.Kind {
	case EntryUser:
		text := e.Text
		switch {
		case e.From == "switchboard":
			gutter.SetText("Switchboard").SetColor("$inkFaint").Weight(400)
			text = strings.TrimSpace(strings.TrimPrefix(text, "[switchboard]"))
		case e.From == "dispatcher":
			gutter.SetText("Dispatcher").SetColor("$accent")
		case e.From == "parent":
			gutter.SetText("Parent").SetColor("$inkDim")
		case strings.HasPrefix(e.From, "script:"):
			gutter.SetText("Script").SetColor("$inkDim").Tip("Sent by your script " + strings.TrimPrefix(e.From, "script:"))
		case strings.HasPrefix(e.From, sessionOrigin):
			gutter.SetText("Session").SetColor("$inkDim").Tip("Sent by session " + strings.TrimPrefix(e.From, sessionOrigin))
		default:
			gutter.SetText("You").SetColor("$accent")
		}
		if len(e.Images) > 0 {
			body.Add(thumbs(e.Images))
		}
		var txt *caution.Node
		if text != "" && e.From == "switchboard" {
			txt = caution.RichText(caution.Span{Text: text}).FontSize(12).Color("$inkDim").Selectable()
			body.Add(txt)
		} else if text != "" {
			txt = caution.RichText(caution.Span{Text: text}).FontSize(14).Selectable()
			body.Add(txt)
			if orig := f.a.rewriteOf(e.Text); orig != "" {
				body.Add(rewrittenMark(f.v, orig))
			}
		}
		row := f.copyMenus(caution.HStack().Gap(12).Kids(gutter, body), text, []caution.Span{{Text: text}})
		f.list.Add(row)
		f.asks = append(f.asks, userRow{row: row, text: e.Text, n: userIndex(es, i)})
		sh := shown{rev: e.Rev, gutter: gutter, body: body, at: e.At}
		if txt != nil {
			sh.text, sh.spans = txt, []caution.Span{{Text: text}}
		}
		return sh
	case EntryNote:
		gutter.SetText("")
		body.Add(caution.Label(e.Text).FontSize(12).Italic().Color("$inkFaint"))
	case EntryAssistant:
		gutter.SetText(f.name()).SetColor("$ink")
		spans := newFileLinker(f.a.Snapshot().Meta).markdown(e.Text)
		txt := linkText(spans, f.v.openLink).FontSize(14).Selectable()
		body.Add(txt)
		f.list.Add(f.copyMenus(caution.HStack().Gap(12).Kids(gutter, body), e.Text, spans))
		return shown{rev: e.Rev, gutter: gutter, body: body, at: e.At, text: txt, spans: spans}
	case EntryError:
		gutter.SetText("Error").SetColor("$stFail")
		spans := []caution.Span{{Text: e.Text, Mono: true}}
		txt := caution.RichText(spans...).FontSize(13).Color("$stFail").Selectable()
		body.Add(txt)
		f.list.Add(f.copyMenus(caution.HStack().Gap(12).Kids(gutter, body), e.Text, spans))
		return shown{rev: e.Rev, gutter: gutter, body: body, at: e.At, text: txt, spans: spans}
	}
	f.list.Add(caution.HStack().Gap(12).Kids(gutter, body))
	return shown{rev: e.Rev, gutter: gutter, body: body}
}

func (f *focusView) confirmRestore(n int, text string) {
	v, a := f.v, f.a
	errL := caution.Label("").FontSize(12).Color("$stFail")
	v.showDialog(caution.Dialog("Restore files?").CardSize(480, 200).Kids(
		caution.Label("Puts every file in "+shortPathOn(a.Snapshot().Meta.Host, a.Snapshot().Meta.Cwd)+" back to how it was just before “"+clip(oneLine(text), 60)+
			"”. Changes made after that, by the agent or by you, are lost. The conversation stays, and the agent is told on your next message.").
			FontSize(13).Color("$inkDim").Wrap().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16)}),
		errL.Anchor(caution.A{Left: px(20), Right: px(200), Bottom: px(26)}),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(20)}).Kids(
			caution.Button("Cancel").OnClick(v.closeDialog),
			caution.Button("Restore files").Primary().OnClick(func() {
				errL.SetText("Restoring…")
				go func() {
					err := a.Restore(n, text)
					v.s.Update(func() {
						if err != nil {
							errL.SetText(err.Error())
							return
						}
						v.closeDialog()
					})
				}()
			}),
		),
	))
}

func userIndex(es []Entry, i int) int {
	n := 0
	for _, e := range es[:i] {
		if e.Kind == EntryUser {
			n++
		}
	}
	return n
}

func (f *focusView) addTool(e Entry, idx int) shown {
	if f.run == nil {
		r := &toolRun{}
		r.body = caution.VStack().Gap(2).Align("stretch")
		r.headL = caution.Label("").FontSize(12).Color("$inkDim").Anchor(caution.A{Left: px(18), Right: px(0), CenterY: px(0)})
		r.head = caution.Panel().H(24).Kids(
			icon(icCheck, 12, "$stReady").Anchor(caution.A{Left: px(0), CenterY: px(0)}),
			r.headL,
			caution.Glass().HoverFill("$hover").Anchor(fill()).Tip("Show every step").
				OnPick(func(_, _ float64, _ *caution.Node) { f.unfold(r) }),
		)
		r.node = caution.VStack().Gap(2).Align("stretch").Kids(r.body)
		f.list.Add(r.node)
		f.run = r
	}
	r := f.run
	r.tools = append(r.tools, e.Tool)
	text := e.Text
	if text == "" {
		text = e.Tool
	}
	mark := newMark(f.v.set, f.v.later(), icCircle, 12, "$inkFaint")
	name := caution.Label(toolName(e.Tool)).FontSize(12).Color("$inkFaint")
	timer := caution.Label("").FontSize(12).Color("$inkFaint")
	sum := caution.Label(clip(text, 96)).FontSize(12).Mono().Color("$inkDim").Clips()
	stat := caution.RichText().FontSize(11).W(0)
	hit := caution.Glass().HoverFill("$hover").Anchor(fill()).Tip("Show the output").
		OnPick(func(_, _ float64, _ *caution.Node) { f.toggle(idx) })
	var row *caution.Node
	if (e.Tool == "Agent" || e.Tool == "Task") && e.ID != "" && f.subsOK {
		s := Sub{ID: e.ID, Kind: "agent", Desc: text, BG: e.BG}
		hit = caution.Glass().HoverFill("$hover").Anchor(fill()).Tip("Open this sub-agent").
			OnPick(func(_, _ float64, _ *caution.Node) { f.openSub(s) })
	}
	row = caution.Panel().H(22).Kids(
		mark.box.Anchor(caution.A{Left: px(-2), CenterY: px(0)}),
		name.Anchor(caution.A{Left: px(20), CenterY: px(0)}),
		sum.Anchor(caution.A{Left: px(84), Right: px(60), CenterY: px(0)}),
		stat.Anchor(caution.A{Right: px(60), CenterY: px(0)}),
		timer.Anchor(caution.A{Right: px(0), CenterY: px(0)}),
		hit,
	)
	slot := caution.VStack().Align("stretch")
	r.body.Add(caution.VStack().Gap(4).Align("stretch").Kids(row, slot))
	sh := shown{rev: e.Rev, gutter: name, body: slot, mark: mark, timer: timer, run: r, sum: sum, stat: stat, hit: hit}
	f.refreshEntry(&sh, e)
	return sh
}

func (f *focusView) fold(r *toolRun) {
	if len(r.tools) < 3 || r.failed || r.folded {
		return
	}
	seen := map[string]bool{}
	var kinds []string
	for _, t := range r.tools {
		if !seen[t] {
			seen[t] = true
			kinds = append(kinds, t)
		}
	}
	r.headL.SetText(fmt.Sprintf("%d steps  ·  %s  ›", len(r.tools), strings.Join(kinds, ", ")))
	r.body.Remove()
	r.node.Add(r.head)
	r.folded = true
}

func (f *focusView) unfold(r *toolRun) {
	if !r.folded {
		return
	}
	r.head.Remove()
	r.node.Add(r.body)
	r.folded = false
}

func (f *focusView) refreshEntry(sh *shown, e Entry) {
	if e.Kind == EntryWidget && sh.wid != "" {
		f.refreshWidget(sh, e)
		return
	}
	sh.rev = e.Rev
	if e.Kind != EntryTool {
		return
	}
	sh.start, sh.end = e.Start, e.End
	sh.tickTimer()
	switch {
	case e.Failed:
		sh.gutter.SetColor("$stFail")
		sh.mark.set(f.v.set, icFail, "$stFail")
		if sh.run != nil {
			sh.run.failed = true
			f.unfold(sh.run)
		}
	case e.Detail != "" || e.Rev > 0:
		sh.mark.set(f.v.set, icCheck, "$stReady")
	default:
		sh.mark.set(f.v.set, icLoader, "$stWork")
	}
	f.showStat(sh, e)
	if sh.open && sh.isDiff {
		sh.detail.Remove()
		f.showDiff(sh, e)
	}
	if e.Failed && !sh.open && e.Detail != "" {
		f.showDetail(sh, e)
	}
}

func (f *focusView) showStat(sh *shown, e Entry) {
	if len(e.Diff) == 0 {
		return
	}
	added, deleted := diffTotals(e.Diff)
	notes := f.editNoteCount(e.Diff)
	w := textW(diffStat(added, deleted), 11, true) + noteSpansW(notes, 11) + 4
	sh.stat.SetSpans(append(statSpans(added, deleted), noteSpans(notes)...)...).W(w)
	sh.sum.Anchor(caution.A{Left: px(84), Right: px(60 + w + 10), CenterY: px(0)})
	sh.hit.Tip("Show the change")
}

func (f *focusView) showDiff(sh *shown, e Entry) *diffView {
	if f.a != f.v.hub.Dispatcher && f.host == nil {
		f.v.hub.ensureChanges(f.a)
	}
	lines, spots, more := inlineSpots(e.Diff, f.inlineNotes(e.Diff))
	dv := newDiffView()
	dv.still()
	dv.measure = func() (float64, float64) { return f.inlineW(), 1e6 }
	dv.onDismiss, dv.grow = f.dismissNote, true
	dv.onLink = f.v.openLink
	dv.setLines(lines, "")
	dv.setNotes(spots)
	dv.node.H(dv.contentH()).Radius(6)
	box := caution.VStack().Gap(4).Align("stretch").Fill(1).Kids(dv.node)
	if len(e.Diff) > 0 && f.chg != nil && f.a != f.v.hub.Dispatcher {
		box.Add(f.inlineTalks(e, dv))
	}
	if more && f.chg != nil {
		path := e.Diff[0].path
		box.Add(caution.HStack().Kids(
			caution.Panel().H(20).Kids(
				caution.Label("Open in Changes").FontSize(12).Color("$accent").Anchor(caution.A{Left: px(4), Right: px(4), CenterY: px(0)}),
				caution.Glass().HoverFill("$hover").Anchor(fill()).Tip("See the whole change to "+shortPath(path)).
					OnPick(func(_, _ float64, _ *caution.Node) { f.chg.openAt(path) }),
			).W(textW("Open in Changes", 12, false) + 8)))
	}
	sh.detail = caution.HStack().Kids(caution.Panel().W(76), box)
	sh.body.Add(sh.detail)
	sh.open, sh.isDiff = true, true
	return dv
}

func (f *focusView) dismissNote(id string) {
	f.a.DismissNote(id)
	f.v.changesReady(f.a)
}

func (f *focusView) inlineW() float64 {
	w, _ := f.v.s.Viewport()
	return w - sidebarWidth(float64(f.v.set.SidebarW)) - 2*28 - 76
}

func (f *focusView) toggle(i int) {
	if i >= len(f.shown) {
		return
	}
	sh := &f.shown[i]
	es := f.a.Snapshot().Entries
	if sh.open {
		sh.detail.Remove()
		sh.open = false
		return
	}
	if i >= len(es) {
		return
	}
	if e := es[i]; len(e.Diff) > 0 && !e.Failed {
		f.showDiff(sh, e)
		return
	}
	f.showDetail(sh, es[i])
}

func (f *focusView) showDetail(sh *shown, e Entry) {
	if e.Detail == "" {
		return
	}
	var spans []caution.Span
	for _, ln := range strings.Split(trimLines(e.Detail, 14, 1600), "\n") {
		c := "$inkDim"
		switch {
		case e.Failed:
			c = "$stFail"
		case strings.HasPrefix(ln, "+"):
			c = "$stReady"
		case strings.HasPrefix(ln, "-"):
			c = "$stFail"
		}
		spans = append(spans, caution.Span{Text: ln + "\n", Mono: true, Color: c})
	}
	sh.detail = caution.HStack().Kids(caution.Panel().W(76),
		caution.VStack().Pad(8).Bg("$codeBg").Radius(6).Align("stretch").Fill(1).Kids(
			caution.RichText(spans...).FontSize(11).Selectable()))
	sh.body.Add(sh.detail)
	sh.open, sh.isDiff = true, false
}

func (f *focusView) buildCard(s Snapshot) {
	f.card.Clear()
	f.cmdCut = false
	if f.askDlg != nil && f.v.dialog == f.askDlg && (len(s.Pending) == 0 || s.Pending[0].ReqID != f.asked) {
		f.v.closeDialog()
	}
	if s.State == Waiting {
		f.waitCard(s)
		return
	}
	if s.State != NeedsYou || len(s.Pending) == 0 {
		f.card.H(0)
		return
	}
	p := s.Pending[0]
	a := f.a
	if c := s.Meta.Cloud; c != nil {
		text, _ := statusLine(s)
		f.card.H(56).Kids(
			caution.Panel().W(3).Bg("$stNeed").Anchor(caution.A{Left: px(0), Top: px(0), Bottom: px(0)}),
			caution.Label(clip(text, 110)).FontSize(13).Weight(600).Color("$stNeed").
				Anchor(caution.A{Left: px(24), Right: px(200), CenterY: px(0)}),
			caution.Button("Open on claude.ai").Primary().Tip("Only claude.ai can answer a cloud session's prompt").
				Anchor(caution.A{Right: px(20), CenterY: px(0)}).OnClick(func() { openURL(c.URL) }),
		)
		return
	}
	if len(p.Questions) > 0 || p.Tool == "ExitPlanMode" {
		label := f.name() + " has a question."
		if p.Tool == "ExitPlanMode" {
			label = f.name() + " has a plan for you to review."
		}
		f.card.H(56).Kids(
			caution.Label(label).FontSize(13).Weight(600).Color("$stNeed").
				Anchor(caution.A{Left: px(24), CenterY: px(0)}),
			caution.Button("Show").Primary().Anchor(caution.A{Right: px(20), CenterY: px(0)}).
				OnClick(func() { f.ask(p) }),
		)
		if f.asked != p.ReqID {
			f.ask(p)
		}
		return
	}
	detail := p.Summary
	if c, ok := p.Input["command"].(string); ok && p.Tool == "Bash" {
		detail = c
	}
	if c, ok := p.Input["script"].(string); ok && p.Tool == "save_script" {
		detail = p.Summary + "\n\n" + c
	}
	labels := []string{denyLabel, allowLabel}
	if p.CanAlways {
		labels = append(labels, alwaysLabel)
	}
	if canAllowProject(f.a.Snapshot().Meta, p) {
		labels = append(labels, projectLabel)
	}
	buttonsW := float64(len(labels)-1) * 6
	for _, l := range labels {
		buttonsW += buttonW(l)
	}
	lead := f.name() + " wants to " + plainTool(p.Tool, "")
	room := f.paneW() - 20 - 16 - 12 - textW(lead, 13, false) - 12 - 40 - buttonsW
	chip, h, cut := fitCommand(detail, room, f.expanded == p.ReqID)
	f.cmdCut = cut
	left := []*caution.Node{icon(icHand, 16, "$stNeed"), caution.Label(lead).FontSize(13).Weight(600).Color("$stNeed"), chip}
	if cut {
		left = append(left, caution.Button("Show all").Tip(showAllTip).
			OnClick(func() { f.expanded = p.ReqID; f.buildCard(f.a.Snapshot()) }))
	}
	right := caution.VStack().Gap(6).Align("end").Anchor(caution.A{Right: px(20), CenterY: px(0)}).Kids(
		caution.HStack().Gap(6).Align("center").Kids(
			caution.Button(denyLabel).OnClick(func() { a.Answer(p.ReqID, false, false, nil) }),
			f.alwaysProject(p),
			f.always(p),
			caution.Button(allowLabel).Primary().OnClick(func() { a.Answer(p.ReqID, true, false, nil) }),
		))
	rightH := 28.0
	if p.CanAlways {
		lines, _ := wrapCommand(alwaysRule(f.a.Snapshot().Meta.Provider, p), max(12, int(buttonsW/(ruleFont*monoEm))), 0)
		right.Add(caution.Label(strings.Join(lines, "\n")).FontSize(ruleFont).Mono().Color("$inkFaint").Wrap().W(buttonsW))
		rightH += 6 + float64(len(lines))*ruleLineH
	}
	f.card.H(max(64+h-24, rightH+28)).Kids(
		caution.Panel().W(3).Bg("$stNeed").Anchor(caution.A{Left: px(0), Top: px(0), Bottom: px(0)}),
		caution.HStack().Gap(12).Align("start").Anchor(caution.A{Left: px(20), Right: px(buttonsW + 40), CenterY: px(0)}).Kids(left...),
		right,
	)
}

var (
	allowLabel  = "Allow  " + platform.ModLabel + "Y"
	denyLabel   = "Deny  " + platform.ShiftLabel + platform.ModLabel + "D"
	alwaysLabel = "Always  " + platform.ShiftLabel + platform.ModLabel + "Y"
)

const projectLabel = "Always in project"

func (f *focusView) paneW() float64 {
	w := 1320.0
	if f.v.s != nil {
		w, _ = f.v.s.Viewport()
	}
	return w - sidebarWidth(float64(f.v.set.SidebarW))
}

func (f *focusView) ask(p *Pending) {
	f.asked = p.ReqID
	a := f.a
	v := f.v
	if p.Tool == "ExitPlanMode" {
		plan, _ := p.Input["plan"].(string)
		d := caution.Dialog("Review the plan").CardSize(720, 560).Kids(
			caution.Scroll().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(12), Bottom: px(64)}).Kids(
				caution.VStack().Align("stretch").Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)}).Kids(linkText(newFileLinker(a.Snapshot().Meta).markdown(plan), v.openLink).FontSize(14).Selectable()),
			),
			caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(18)}).Kids(
				caution.Button("Keep planning").OnClick(func() { v.closeDialog(); a.Answer(p.ReqID, false, false, nil) }),
				caution.Button("Approve").Primary().OnClick(func() { v.closeDialog(); a.Answer(p.ReqID, true, false, nil) }),
			),
		)
		v.showDialog(d)
		f.askDlg = d
		return
	}

	form := newAskForm(p.Questions, func(answers map[string]string) {
		v.closeDialog()
		a.Answer(p.ReqID, true, false, answers)
	})
	send := caution.Button("Answer")
	var allCards [][]*optionCard
	var fields []*caution.Node
	form.onClearText = func(qi int) { fields[qi].SetValueNow("") }
	form.onChange = func() {
		for qi, cards := range allCards {
			for _, c := range cards {
				c.set(form.picked(qi, c.label))
			}
		}
		send.SetProp("primary", form.ready()).SetProp("default", form.ready())
	}
	list := caution.VStack().Gap(10).Align("stretch").Anchor(caution.A{Left: px(0), Right: px(30), Top: px(0)})
	h := 120.0
	for qi, q := range p.Questions {
		if qi > 0 {
			list.Add(caution.Panel().H(8))
			h += 18
		}
		if q.Header != "" {
			list.Add(caution.Label(strings.ToUpper(q.Header)).FontSize(11).Weight(650).Color("$inkFaint"))
			h += 24
		}
		list.Add(linkText(linkSpans(caution.Span{Text: q.Question, Bold: true}), v.openLink).FontSize(14))
		h += float64(len(wrapLines(q.Question, 14, askTextW+40)))*20 + 10
		var cards []*optionCard
		for _, o := range q.Options {
			c := newOptionCard(o, q.MultiSelect, v.openLink)
			cards = append(cards, c)
			c.onPick = func() { form.pick(qi, c.label) }
			list.Add(c.node)
			h += c.h + 10
		}
		allCards = append(allCards, cards)
		other := caution.TextField("").Placeholder("Or type an answer")
		other.OnInput(func(s string) { form.typed(qi, s) })
		other.OnSubmit(func(string) { form.submit() })
		fields = append(fields, other)
		list.Add(other)
		h += 40
	}
	send.OnClick(form.submit)
	send.SetProp("primary", form.ready()).SetProp("default", form.ready())
	d := caution.Dialog(f.name()+" is asking").CardSize(askW, min(h, 680)).Kids(
		caution.Scroll().Anchor(caution.A{Left: px(20), Right: px(10), Top: px(12), Bottom: px(64)}).Kids(list),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(18)}).Kids(
			caution.Button("Skip").Tip("Decline to answer").OnClick(func() { v.closeDialog(); a.Answer(p.ReqID, false, false, nil) }),
			send,
		),
	)
	v.showDialog(d)
	f.askDlg = d
	v.askSend = form.submit
}

const noneSelected = "None selected"

type askForm struct {
	qs          []Question
	sel         []map[string]bool
	text        []string
	send        func(map[string]string)
	sent        bool
	onClearText func(int)
	onChange    func()
}

func newAskForm(qs []Question, send func(map[string]string)) *askForm {
	f := &askForm{qs: qs, send: send, text: make([]string, len(qs))}
	for range qs {
		f.sel = append(f.sel, map[string]bool{})
	}
	return f
}

func (f *askForm) pick(qi int, label string) {
	if f.text[qi] != "" {
		f.text[qi] = ""
		if f.onClearText != nil {
			f.onClearText(qi)
		}
	}
	if f.qs[qi].MultiSelect {
		f.sel[qi][label] = !f.sel[qi][label]
	} else {
		f.sel[qi] = map[string]bool{label: true}
	}
	f.changed()
}

func (f *askForm) typed(qi int, s string) {
	f.text[qi] = s
	if strings.TrimSpace(s) != "" {
		f.sel[qi] = map[string]bool{}
	}
	f.changed()
}

func (f *askForm) picked(qi int, label string) bool { return f.sel[qi][label] }

func (f *askForm) answer(qi int) string {
	if x := strings.TrimSpace(f.text[qi]); x != "" {
		return x
	}
	var sel []string
	for _, o := range f.qs[qi].Options {
		if f.sel[qi][o.Label] {
			sel = append(sel, o.Label)
		}
	}
	if len(sel) == 0 && f.qs[qi].MultiSelect {
		return noneSelected
	}
	return strings.Join(sel, ", ")
}

func (f *askForm) ready() bool {
	for qi := range f.qs {
		if f.answer(qi) == "" {
			return false
		}
	}
	return true
}

func (f *askForm) submit() {
	if f.sent || !f.ready() {
		return
	}
	f.sent = true
	answers := map[string]string{}
	for qi, q := range f.qs {
		answers[q.Question] = f.answer(qi)
	}
	f.send(answers)
}

func (f *askForm) changed() {
	if f.onChange != nil {
		f.onChange()
	}
}

func (f *focusView) restyle() {
	if f.bar != nil {
		f.bar.Remove()
		f.bar = nil
	}
	if f.state != Working && f.state != Starting {
		return
	}
	r, g, b := tokenRGB(f.v.set, stateToken(f.state))
	tint := map[string]float64{"tintR": r, "tintG": g, "tintB": b, "u_fps": motionFPS}
	f.bar = caution.Shader(caution.FX{Frag: barFrag, Animate: true, Uniforms: tint}).H(2).
		Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)})
	f.statusBar.Add(f.bar)
}

func (f *focusView) hint() string {
	if providerOf(f.a.Snapshot().Meta) == "claude" {
		return "Message " + f.name() + ", / for commands and skills, @ for a file"
	}
	return "Message " + f.name() + ", @ for a file"
}

func (f *focusView) name() string {
	if f.a == f.v.hub.Dispatcher {
		return "Dispatcher"
	}
	return providerName(f.a.Snapshot().Meta.Provider)
}

func (f *focusView) always(p *Pending) *caution.Node {
	if !p.CanAlways {
		return caution.Panel().W(0)
	}
	return caution.Button(alwaysLabel).Tip(alwaysRule(f.a.Snapshot().Meta.Provider, p)).
		OnClick(func() { f.a.Answer(p.ReqID, true, true, nil) })
}

func (f *focusView) alwaysProject(p *Pending) *caution.Node {
	m := f.a.Snapshot().Meta
	if !canAllowProject(m, p) {
		return caution.Panel().W(0)
	}
	path := projectSettingsPath(m)
	return caution.Button(projectLabel).Tip("Allow this in every Claude session in the project. Saves the rule to " + shortPath(path) + ".").
		OnClick(func() {
			if err := f.a.AllowProject(p); err != nil {
				a := f.a
				a.mu.Lock()
				a.addEntry(Entry{Kind: EntryNote, Text: "Could not save the rule for the project: " + err.Error() + ". Allowed it for this session."})
				a.mu.Unlock()
				a.changed()
				a.Answer(p.ReqID, true, true, nil)
			}
		})
}

const (
	askW     = 680.0
	askTextW = askW - 40 - 14 - 56
)

type optionCard struct {
	node, bg, mark *caution.Node
	label          string
	multi          bool
	h              float64
	onPick         func()
}

func newOptionCard(o Option, multi bool, open func(string)) *optionCard {
	c := &optionCard{label: o.Label, multi: multi}
	c.h = 18 + float64(len(wrapLines(o.Label, 13, askTextW)))*19
	if o.Description != "" {
		c.h += 2 + float64(len(wrapLines(o.Description, 12, askTextW)))*17
	}
	c.bg = caution.Panel().Radius(8).Bg("$panelAlt").Border("$edgeSoft", 1).Anchor(fill())
	c.mark = icon("", 15, "$inkFaint").Anchor(caution.A{Left: px(14), Top: px(10)})
	text := caution.VStack().Gap(2).Align("stretch").Anchor(caution.A{Left: px(40), Right: px(14), Top: px(9)}).Kids(
		caution.Label(o.Label).FontSize(13).Weight(600).Wrap())
	if o.Description != "" {
		text.Add(linkText(textSpans(o.Description), open).ClickThrough().FontSize(12).Color("$inkDim"))
	}
	c.node = caution.Panel().H(c.h).NoFade().Kids(
		c.bg, c.mark,
		caution.Glass().HoverFill("$hover").Anchor(fill()).
			OnPick(func(_, _ float64, _ *caution.Node) {
				if c.onPick != nil {
					c.onPick()
				}
			}),
		text,
	)
	c.set(false)
	return c
}

func (c *optionCard) set(on bool) {
	glyph := icCircle
	if c.multi {
		glyph = icSquare
	}
	if on {
		c.mark.SetText(icCheck).SetColor("$accent")
		c.bg.Bg("$control").Border("$accent", 1)
		return
	}
	c.mark.SetText(glyph).SetColor("$inkFaint")
	c.bg.Bg("$panelAlt").Border("$edgeSoft", 1)
}

func wrapLines(s string, size, width float64) []string {
	var lines []string
	for _, para := range strings.Split(s, "\n") {
		line := ""
		for _, w := range strings.Fields(para) {
			next := w
			if line != "" {
				next = line + " " + w
			}
			if line != "" && textW(next, size, false)*1.05 > width {
				lines = append(lines, line)
				line = w
				continue
			}
			line = next
		}
		lines = append(lines, line)
	}
	return lines
}

func (f *focusView) waitCard(s Snapshot) {
	a := f.a
	f.card.H(56).Kids(
		caution.Panel().W(3).Bg("$stNeed").Anchor(caution.A{Left: px(0), Top: px(0), Bottom: px(0)}),
		caution.Label(f.name()+" hit its usage limit. Switchboard resumes it at "+resumeLabel(s.Meta.ResumeAt, clock())+".").
			FontSize(13).Weight(600).Color("$stNeed").Anchor(caution.A{Left: px(24), CenterY: px(0)}),
		caution.HStack().Gap(8).Align("center").Anchor(caution.A{Right: px(20), CenterY: px(0)}).Kids(
			caution.Button("Stop waiting").Tip("Leave it Ready; nothing is sent").OnClick(func() { go a.CancelWait() }),
			caution.Button("Resume now").Primary().Tip("Send the continue message now").OnClick(func() { go a.ResumeNow() }),
		),
	)
}
