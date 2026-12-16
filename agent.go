package main

import (
	"cmp"
	"context"
	"crypto/rand"
	"fmt"
	"log"
	"maps"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"sync"
	"time"

	"switchboard/host"
	"switchboard/repo"
	"switchboard/widget"
)

type State int

const (
	Ended State = iota
	Starting
	Working
	NeedsYou
	Done
	Failed
	Interrupted
	Waiting
	Background
)

func (s State) String() string {
	if s == Starting {
		return "Starting"
	}
	return stateWords[groupOf(s)]
}

func (a *Agent) lastState() string {
	if a.stopAsked {
		return "stopped"
	}
	switch a.State {
	case Working, Starting:
		return "interrupted"
	case Interrupted:
		if a.Meta.Last == "background" {
			return "background"
		}
		return "interrupted"
	case Background:
		return "background"
	case NeedsYou, Done:
		return "ready"
	case Failed:
		return "failed"
	case Waiting:
		return "waiting"
	case Ended:
		if a.stopped {
			return "stopped"
		}
	}
	return a.Meta.Last
}

func restoredState(last string) State {
	switch last {
	case "interrupted", "background":
		return Interrupted
	case "failed":
		return Failed
	case "waiting":
		return Waiting
	case "stopped":
		return Ended
	}
	return Done
}

type EntryKind int

const (
	EntryUser EntryKind = iota
	EntryAssistant
	EntryTool
	EntryError
	EntryNote
	EntryWidget
)

type Entry struct {
	ID        string
	Kind      EntryKind
	Text      string
	Tool      string
	Detail    string
	Failed    bool
	BG        bool
	Rev       int
	Start     time.Time
	End       time.Time
	Widget    *widget.Widget
	Answer    *widget.Answer
	Images    []Image
	Diff      []fileDiff
	Questions []Question
	From      string
	At        time.Time
}

type Option struct {
	Label       string `json:"label"`
	Description string `json:"description"`
}

type Question struct {
	Question    string   `json:"question"`
	Header      string   `json:"header"`
	Options     []Option `json:"options"`
	MultiSelect bool     `json:"multiSelect"`
}

type Pending struct {
	ReqID       string
	Tool        string
	Summary     string
	Input       map[string]any
	Suggestions []any
	Questions   []Question
	CanAlways   bool
	raw         any
	decide      func(allow bool)
	concerns    []*Pending
	screened    bool
}

type Queued struct {
	ID      int
	Text    string
	From    string
	Editing bool
	Images  []Image
}

type Meta struct {
	ID           string            `json:"id"`
	Provider     string            `json:"provider,omitempty"`
	Thread       string            `json:"thread,omitempty"`
	Title        string            `json:"title"`
	Cwd          string            `json:"cwd"`
	Host         string            `json:"host,omitempty"`
	Account      string            `json:"account,omitempty"`
	HostProc     string            `json:"hostProc,omitempty"`
	Cloud        *CloudRef         `json:"cloud,omitempty"`
	Model        string            `json:"model,omitempty"`
	Effort       string            `json:"effort,omitempty"`
	Mode         string            `json:"mode"`
	Parent       string            `json:"parent,omitempty"`
	Goal         string            `json:"goal,omitempty"`
	Repo         string            `json:"repo,omitempty"`
	Worktree     string            `json:"worktree,omitempty"`
	WorkBranch   string            `json:"workBranch,omitempty"`
	Base         string            `json:"base,omitempty"`
	SetupIgnored []string          `json:"setupIgnored,omitempty"`
	Checkpoints  []string          `json:"checkpoints,omitempty"`
	Created      time.Time         `json:"created"`
	Launched     bool              `json:"launched"`
	Last         string            `json:"last,omitempty"`
	ResumeAt     time.Time         `json:"resumeAt,omitzero"`
	Notes        []Note            `json:"notes,omitempty"`
	Dismissed    []Note            `json:"dismissed,omitempty"`
	NotesHidden  bool              `json:"notesHidden,omitempty"`
	About        *About            `json:"about,omitempty"`
	Cost         *float64          `json:"cost,omitempty"`
	TurnBy       string            `json:"turnBy,omitempty"`
	Touched      map[string]string `json:"touched,omitempty"`
	Shell        shellLines        `json:"shell,omitempty"`
	Tools        map[string]string `json:"tools,omitempty"`
	Brief        string            `json:"brief,omitempty"`
	Prompt       string            `json:"prompt,omitempty"`
	Held         bool              `json:"held,omitempty"`
	Origins      map[string]string `json:"origins,omitempty"`
	Operator     string            `json:"operator,omitempty"`
	Unreflected  bool              `json:"unreflected,omitempty"`
	Archived     time.Time         `json:"archived,omitzero"`
	Seen         time.Time         `json:"seen,omitzero"`
	Finished     time.Time         `json:"finished,omitzero"`
}

type driver interface {
	launch(a *Agent) (*proc, error)
	send(a *Agent, text string, imgs []Image) error
	interrupt(a *Agent)
	answer(a *Agent, p *Pending, allow, always bool, answers map[string]string, reason string)
	setMode(a *Agent, mode string)
	setEffort(a *Agent, effort string)
	history(a *Agent)
}

type Agent struct {
	hub *Hub
	drv driver

	rewrites map[string]string
	mu       sync.Mutex
	Meta     Meta
	State    State
	Activity string
	Branch   string
	Entries  []Entry
	Pending  []*Pending
	Cost     float64
	TurnFrom time.Time
	Err      string

	finish       *finishStatus
	finishCancel context.CancelFunc
	finishRev    int

	queue    []Queued
	queueID  int
	editing  int
	unread   [][]Queued
	turnMsgs []Queued

	extraArgs func() []string

	p          *proc
	procModel  string
	effortSeen string
	toolIdx    map[string]int

	costBase, procCost float64
	edited             map[string]bool
	claims             repo.Claims
	costUnknown        bool
	ctxUsed, ctxWindow int
	replaying          bool
	replayEnded        bool
	lastAt             time.Time
	station            string
	demoAsked          bool
	subs               map[string]*Sub
	subOrder           []string
	stopped            bool
	stopAsked          bool
	lastAtQuit         string
	liveReplay         bool
	sendAfterStop      bool
	replayDeny         []*Pending
	askedFrom          State
	turn               string
	marks              []Mark
	note               string
	cleared            int
	resetting          bool
	widgets            map[string]int
	widgetUses         map[string]map[string]any
	claimed            bool
	settingUp          bool
	startNote          string
	conflicts          []string
	idleFrom           time.Time
	compacting         bool
	idleCompacted      bool
	cloudAt            string
	cloudSeen          map[string]bool
	cloudOpen          []cloudTool
	cloudEcho          []string
	cloudNext          time.Time
	cloudTipNext       time.Time
	refl               *reflection
	memTool            bool
}

type Mark struct {
	At    time.Time
	Phase string
}

type Sub struct {
	ID       string
	TaskID   string
	Kind     string
	Desc     string
	Activity string
	Start    time.Time
	BG       bool
	Agent    string
	Out      string
	Cmd      string
}

func background(subs []Sub) []Sub {
	var out []Sub
	for _, s := range subs {
		if s.BG {
			out = append(out, s)
		}
	}
	return out
}

func workCounts(subs []Sub) string {
	n := map[string]int{}
	for _, s := range subs {
		n[s.Kind]++
	}
	var parts []string
	for _, k := range []string{"agent", "command", "monitor"} {
		switch {
		case n[k] == 1:
			parts = append(parts, "1 "+k)
		case n[k] > 1:
			parts = append(parts, fmt.Sprintf("%d %ss", n[k], k))
		}
	}
	return strings.Join(parts, ", ")
}

func waitingOn(subs []Sub) string {
	if c := workCounts(background(subs)); c != "" {
		return "Waiting on " + c
	}
	return ""
}

type Snapshot struct {
	Meta           Meta
	State          State
	Activity       string
	Branch         string
	Entries        []Entry
	Pending        []*Pending
	Queued         []Queued
	Cost           float64
	CostUnknown    bool
	TurnFrom       time.Time
	LastAt         time.Time
	Err            string
	Station        string
	Subs           []Sub
	Marks          []Mark
	CtxUsed        int
	CtxWindow      int
	Cleared        int
	ReportedEffort string
	Conflicts      []string
	Finish         *finishStatus
}

func newID() string {
	var b [16]byte
	_, _ = rand.Read(b[:])
	b[6] = b[6]&0x0f | 0x40
	b[8] = b[8]&0x3f | 0x80
	return fmt.Sprintf("%x-%x-%x-%x-%x", b[0:4], b[4:6], b[6:8], b[8:10], b[10:])
}

func newAgent(h *Hub, m Meta) *Agent {
	a := &Agent{hub: h, Meta: m, State: Ended, toolIdx: map[string]int{}}
	a.drv = driverFor(m.Provider)
	if h != nil && h.demo {
		a.drv = demoDriver{}
	}
	if m.Cost != nil {
		a.Cost, a.costBase = *m.Cost, *m.Cost
	} else {
		a.costUnknown = m.Launched
	}
	if m.Provider == "codex" || m.Provider == "gemini" || m.Cloud != nil {
		a.costUnknown = true
	}
	a.Meta.Cost = nil
	return a
}

func (m Meta) copied() Meta {
	if m.Cloud != nil {
		c := *m.Cloud
		m.Cloud = &c
	}
	return m
}

func (a *Agent) savedMeta() Meta {
	m := a.Meta.copied()
	if !a.costUnknown {
		c := a.Cost
		m.Cost = &c
	}
	return m
}

type spend struct {
	known          float64
	some, unknowns bool
}

func (s *spend) add(snap Snapshot) {
	if snap.CostUnknown {
		s.unknowns = true
		return
	}
	s.known += snap.Cost
	s.some = true
}

func shownCost(s Snapshot) string {
	if s.CostUnknown || s.Cost <= 0 {
		return ""
	}
	return fmt.Sprintf("$%.2f", s.Cost)
}

func (s spend) unknown() bool { return s.unknowns && !s.some }

func (s spend) String() string {
	switch {
	case s.unknown():
		return ""
	case s.unknowns:
		return fmt.Sprintf("$%.2f+", s.known)
	}
	return fmt.Sprintf("$%.2f", s.known)
}

func (a *Agent) changed() {
	a.mu.Lock()
	a.markPhase()
	save := false
	if a != a.hub.Dispatcher && !a.hub.quitting.Load() {
		if l := a.lastState(); l != a.Meta.Last {
			a.Meta.Last, save = l, true
		}
	}
	a.mu.Unlock()
	a.hub.notify(a)
	if save {
		go a.hub.save()
	}
}

func (a *Agent) markPhase() {
	ph := ""
	switch a.State {
	case NeedsYou:
		ph = "You"
	case Working, Starting:
		ph = a.station
		if ph == "" {
			ph = "Think"
		}
	}
	if n := len(a.marks); n > 0 && a.marks[n-1].Phase == ph {
		return
	}
	if len(a.marks) == 0 && ph == "" {
		return
	}
	a.marks = append(a.marks, Mark{time.Now(), ph})
	if len(a.marks) > 400 {
		a.marks = a.marks[len(a.marks)-300:]
	}
}

func (a *Agent) Snapshot() Snapshot {
	a.mu.Lock()
	defer a.mu.Unlock()
	act := a.Activity
	if a.refl != nil && a.busy() {
		act = "Reflecting"
	}
	return Snapshot{
		Meta: a.Meta.copied(), State: a.State, Activity: act, Branch: a.Branch,
		Entries: append([]Entry(nil), a.Entries...), Pending: append([]*Pending(nil), a.Pending...),
		Cost: a.Cost, CostUnknown: a.costUnknown, TurnFrom: a.TurnFrom, LastAt: a.lastAt, Err: a.Err, Station: a.station, Subs: a.subList(),
		Marks: append([]Mark(nil), a.marks...), CtxUsed: a.ctxUsed, CtxWindow: a.ctxWindow,
		Cleared: a.cleared, Queued: a.queued(), ReportedEffort: a.effortSeen, Conflicts: a.conflicts,
		Finish: a.finishSnap(),
	}
}

func (a *Agent) queued() []Queued {
	out := append([]Queued(nil), a.queue...)
	for i := range out {
		out[i].Editing = out[i].ID == a.editing
	}
	return out
}

func (a *Agent) clearConversation() {
	a.Entries = nil
	a.toolIdx = map[string]int{}
	a.widgets = nil
	a.cleared++
	a.resetting = true
}

func (a *Agent) adoptSession(id string) {
	if !a.resetting || id == "" {
		return
	}
	a.resetting = false
	if id != a.Meta.ID {
		a.Meta.ID = id
		go a.hub.save()
	}
}

func (a *Agent) addEntry(e Entry) int {
	if !a.replaying {
		a.lastAt = time.Now()
		e.At = a.lastAt
	}
	if e.Kind == EntryUser && e.From == "" {
		e.From = messageOrigin(a.Meta, e.Text)
	}
	a.Entries = append(a.Entries, e)
	return len(a.Entries) - 1
}

func (a *Agent) fail(err error) {
	a.mu.Lock()
	a.unread = nil
	a.State = Failed
	a.Err = err.Error()
	a.addEntry(Entry{Kind: EntryError, Text: err.Error()})
	a.mu.Unlock()
	a.changed()
}

func (a *Agent) Send(text string) { a.SendFrom(text, "") }

func (a *Agent) busy() bool { return a.State.busy() }

type steerer interface{ steersMidTurn() }

func (a *Agent) steers() bool {
	_, ok := a.drv.(steerer)
	return ok
}

func (a *Agent) steerable() bool {
	return a.steers() && a.State == Working && a.p != nil && !a.compacting && len(a.Pending) == 0 &&
		a.editing == 0 && !a.stopAsked && !a.waitsForHost()
}

func (a *Agent) consumed() bool {
	if len(a.unread) == 0 {
		return false
	}
	a.turnMsgs = append(a.turnMsgs, a.unread[0]...)
	a.unread = a.unread[1:]
	by := turnSource(a.turnMsgs)
	if by == "" || by == a.Meta.TurnBy {
		return false
	}
	a.Meta.TurnBy = by
	return true
}

func (a *Agent) enqueue(text, from string) { a.enqueueWith(text, from, nil) }

func (a *Agent) enqueueWith(text, from string, imgs []Image) {
	a.queueID++
	a.queue = append(a.queue, Queued{ID: a.queueID, Text: text, From: from, Images: imgs})
}

func (a *Agent) Queue(text, from string, denyPending bool) (bool, *Pending) {
	text = strings.TrimSpace(text)
	a.wakeHost(a.Snapshot().Meta.Host)
	a.mu.Lock()
	waiting := a.blockingPrompt(denyPending)
	held := text != "" && (a.refl != nil || (a.busy() && !a.steerable()) || a.editing != 0 || waiting != nil || a.waitsForHost())
	if held {
		a.enqueue(text, from)
	}
	a.mu.Unlock()
	if held {
		a.changed()
	}
	return held, waiting
}

func (a *Agent) blockingPrompt(denyPending bool) *Pending {
	var hold *Pending
	for _, p := range a.Pending {
		if len(p.Questions) > 0 {
			return p
		}
		if !denyPending && hold == nil {
			hold = p
		}
	}
	return hold
}

func turnSource(msgs []Queued) string {
	var user, disp, sb, scr, ses bool
	for _, q := range msgs {
		switch {
		case q.From == "dispatcher":
			disp = true
		case q.From == "switchboard":
			sb = true
		case strings.HasPrefix(q.From, "script:"):
			scr = true
		case strings.HasPrefix(q.From, sessionOrigin):
			ses = true
		default:
			user = true
		}
	}
	switch {
	case user && disp:
		return "user and dispatcher"
	case scr:
		return "script"
	case user:
		return "user"
	case disp:
		return "dispatcher"
	case ses:
		return "session"
	case sb:
		return "switchboard"
	}
	return ""
}

func userFrom(from string) string {
	if from == "dispatcher" || from == "switchboard" || strings.HasPrefix(from, "script:") || strings.HasPrefix(from, sessionOrigin) {
		return from
	}
	return "user"
}

func messageOrigin(m Meta, text string) string {
	if o := m.Origins[text]; o != "" {
		return o
	}
	if strings.HasPrefix(text, "[switchboard]") {
		return "switchboard"
	}
	if reportsToDispatcher(m.Parent) && m.Brief != "" && text == m.Brief {
		return m.Parent
	}
	return ""
}

func (a *Agent) noteOrigins(said []Queued, send string) {
	if len(said) == 0 {
		return
	}
	bare := a.Meta
	bare.Origins = nil
	add := map[string]string{}
	keep := func(text, from string) {
		if derived := cmp.Or(messageOrigin(bare, text), "user"); derived != from {
			add[text] = from
		}
	}
	from := userFrom(said[0].From)
	for _, q := range said {
		if userFrom(q.From) != from {
			from = "user"
		}
		keep(q.Text, userFrom(q.From))
	}
	if len(said) > 1 || send != said[0].Text {
		keep(send, from)
	}
	if len(add) == 0 {
		return
	}
	origins := maps.Clone(a.Meta.Origins)
	if origins == nil {
		origins = map[string]string{}
	}
	maps.Copy(origins, add)
	a.Meta.Origins = origins
}

func (a *Agent) ClearQueued(id int) {
	a.mu.Lock()
	for _, q := range a.queue {
		if q.ID == id && q.From == "widget" {
			a.unanswerWidgets(q.Text)
		}
	}
	a.dropQueued(id)
	a.mu.Unlock()
	a.changed()
	a.flush()
}

func (a *Agent) dropQueued(id int) {
	for i, q := range a.queue {
		if q.ID == id {
			a.queue = append(a.queue[:i:i], a.queue[i+1:]...)
			break
		}
	}
	if a.editing == id {
		a.editing = 0
	}
}

func (a *Agent) BeginEdit(id int) (string, bool) {
	a.mu.Lock()
	defer a.changed()
	defer a.mu.Unlock()
	for _, q := range a.queue {
		if q.ID == id && q.From != "widget" {
			a.editing = id
			return q.Text, true
		}
	}
	return "", false
}

func (a *Agent) SwitchEdit(from, to int) (string, bool) {
	a.mu.Lock()
	for _, q := range a.queue {
		if q.ID == to && q.From != "widget" {
			a.editing = to
			a.mu.Unlock()
			a.changed()
			return q.Text, true
		}
	}
	if a.editing == from {
		a.editing = 0
	}
	a.mu.Unlock()
	a.changed()
	go a.flush()
	return "", false
}

func (a *Agent) EndEdit(id int, text string, save bool) {
	text = strings.TrimSpace(text)
	a.mu.Lock()
	if a.editing == id {
		a.editing = 0
	}
	if save && text == "" && !slices.ContainsFunc(a.queue, func(q Queued) bool { return q.ID == id && len(q.Images) > 0 }) {
		a.dropQueued(id)
	}
	for i := range a.queue {
		if save && a.queue[i].ID == id {
			a.queue[i].Text = text
		}
	}
	a.mu.Unlock()
	a.changed()
	a.flush()
}

func (a *Agent) SendNow(text string) bool { return a.SendNowImages(text, nil) }

func (a *Agent) SendNowImages(text string, imgs []Image) bool {
	text = strings.TrimSpace(text)
	a.mu.Lock()
	if text != "" || len(imgs) > 0 {
		a.enqueueWith(text, "", imgs)
	}
	a.editing = 0
	live := a.busy() && a.p != nil && !a.compacting && a.refl == nil
	a.mu.Unlock()
	a.changed()
	if live {
		a.drv.interrupt(a)
		return true
	}
	a.SendFrom("", "")
	return false
}

func (a *Agent) waitsForHost() bool {
	if a.Meta.Host == "" || a.Meta.Cloud != nil {
		return false
	}
	if a.p == nil && a.Meta.HostProc != "" {
		return true
	}
	return hostState(a.Meta.Host) != host.Connected
}

func (a *Agent) wakeHost(on string) {
	if on != "" && suspended(on) {
		go a.hub.wakeIdle(on)
	}
}

func (a *Agent) flushQueued() {
	a.mu.Lock()
	ready := (!a.busy() || a.steerable()) && a.editing == 0 && len(a.queue) > 0 && !a.waitsForHost() && !a.stopAsked && !a.settingUp
	a.mu.Unlock()
	if ready {
		a.SendFrom("", "")
	}
}

func (a *Agent) flush() {
	a.mu.Lock()
	ready := (a.State == Done || a.State == Background || a.steerable()) && a.editing == 0 && len(a.queue) > 0
	a.mu.Unlock()
	if ready {
		a.SendFrom("", "")
	}
}

func (a *Agent) SendFrom(text, from string) { a.deliver(text, from, nil) }

func (a *Agent) SendImages(text string, imgs []Image) { a.deliver(text, "", imgs) }

func (a *Agent) deliver(text, from string, imgs []Image) {
	text = strings.TrimSpace(text)
	if text != "" && (from == "" || from == "dispatcher") && a.hub != nil && a != a.hub.Dispatcher {
		if t := a.hub.scripts.rewrite(a, text, from); t != text {
			a.mu.Lock()
			if a.rewrites == nil {
				a.rewrites = map[string]string{}
			}
			a.rewrites[t] = text
			a.mu.Unlock()
			text = t
		}
	}
	if text != "" && from != "switchboard" && !strings.HasPrefix(text, "[switchboard]") {
		a.mu.Lock()
		if a.Meta.Prompt == "" {
			a.Meta.Prompt = text
		}
		a.mu.Unlock()
	}
	a.wakeHost(a.Snapshot().Meta.Host)
	if a.Snapshot().Meta.Cloud != nil {
		if len(imgs) > 0 {
			a.mu.Lock()
			a.addEntry(Entry{Kind: EntryError, Text: "A cloud session takes text only; the images were not sent."})
			a.mu.Unlock()
			a.changed()
		}
		if text == "" {
			return
		}
		if err := a.hub.cloudSend(a, text); err != nil {
			a.mu.Lock()
			a.addEntry(Entry{Kind: EntryError, Text: err.Error()})
			a.mu.Unlock()
			a.changed()
		}
		return
	}
	has := text != "" || len(imgs) > 0
	a.mu.Lock()
	goal := a.Meta.Goal
	a.mu.Unlock()
	capped, why := a.hub.goalCapped(goal)
	a.mu.Lock()
	a.claimed = false
	if has && a.refl != nil {
		a.enqueueWith(text, from, imgs)
		a.mu.Unlock()
		a.changed()
		return
	}
	stopping := a.p != nil && a.stopAsked
	steer := a.steerable()
	if !steer && (a.busy() || a.settingUp || a.editing != 0 || (from == "dispatcher" && a.blockingPrompt(true) != nil) || a.waitsForHost() || stopping) {
		if has {
			a.enqueueWith(text, from, imgs)
			if stopping {
				a.sendAfterStop = true
			}
		}
		a.mu.Unlock()
		if has {
			a.changed()
		}
		return
	}
	var msgs, kept []Queued
	for _, q := range a.queue {
		if (steer && q.From == "widget") || (a.refl != nil && q.ID != a.refl.prompt) {
			kept = append(kept, q)
		} else {
			msgs = append(msgs, q)
		}
	}
	if has {
		msgs = append(msgs, Queued{Text: text, From: from, Images: imgs})
	}
	if len(msgs) == 0 {
		a.mu.Unlock()
		return
	}
	if capped && turnSource(msgs) == "dispatcher" {
		if has {
			a.enqueueWith(text, from, imgs)
		}
		a.mu.Unlock()
		a.changed()
		go a.hub.report(a, "did not start your message because "+why)
		return
	}
	a.queue = kept
	a.Meta.Held = false
	var texts []string
	var said []Queued
	var sendImgs []Image
	for _, q := range msgs {
		if q.Text != "" {
			texts = append(texts, q.Text)
		}
		sendImgs = append(sendImgs, q.Images...)
		if q.From != "widget" {
			said = append(said, q)
		}
	}
	var old *proc
	running, toolsMoved := true, false
	if !steer {
		if a.p != nil && a.procModel != a.Meta.Model && a.State != NeedsYou && !a.hasBackground() {
			old, a.p = a.p, nil
			a.costBase += a.procCost
			a.procCost = 0
		}
		running = a.p != nil
		if !running {
			toolsMoved = a.noteToolChanges()
		}
	}
	joined := strings.Join(texts, "\n\n")
	send := joined
	if a.note != "" {
		send, a.note = a.note+"\n\n"+joined, ""
	}
	a.noteOrigins(said, send)
	if steer {
		for _, q := range said {
			a.addEntry(Entry{Kind: EntryUser, Text: q.Text, Images: q.Images, From: userFrom(q.From)})
		}
		a.unread = append(a.unread, msgs)
		a.mu.Unlock()
		a.changed()
		a.checkpoint(said)
		if err := a.drv.send(a, send, sendImgs); err != nil {
			a.fail(err)
		}
		return
	}
	if !running {
		a.stopped, a.stopAsked = false, false
		a.procModel = a.Meta.Model
		a.effortSeen = ""
		a.unread = nil
	}
	if a.steers() {
		a.unread = append(a.unread, msgs)
	}
	a.turnMsgs = nil
	a.State = Starting
	a.Meta.TurnBy = turnSource(msgs)
	a.Meta.Unreflected = a.Meta.Operator != ""
	reflecting := a.refl != nil
	declined := a.Pending
	a.Pending = nil
	for _, q := range said {
		a.addEntry(Entry{Kind: EntryUser, Text: q.Text, Images: q.Images, From: userFrom(q.From)})
	}
	a.Activity = "Starting"
	a.TurnFrom = time.Now()
	a.Err = ""
	a.Meta.ResumeAt = time.Time{}
	a.mu.Unlock()
	if toolsMoved {
		go a.hub.save()
	}
	if !reflecting {
		a.hub.reopenGoal(goal)
	}
	if old != nil {
		old.stop()
	}
	a.changed()
	a.checkpoint(said)
	if !running {
		if a == a.hub.Dispatcher {
			if err := a.hub.pickDispatcher(); err != nil {
				a.fail(err)
				return
			}
		}
		p, err := a.drv.launch(a)
		if err != nil {
			a.fail(err)
			return
		}
		a.mu.Lock()
		a.p = p
		if !a.Meta.Launched {
			a.Meta.Launched = true
			go a.hub.save()
		}
		a.mu.Unlock()
	}
	if len(declined) > 0 {
		reason := declineReason(msgs)
		for _, p := range declined {
			if p.decide != nil {
				p.decide(false)
				continue
			}
			a.drv.answer(a, p, false, false, nil, reason)
		}
	}
	a.mu.Lock()
	a.State = Working
	a.Activity = "Thinking"
	a.station = "Think"
	a.mu.Unlock()
	a.changed()
	if err := a.drv.send(a, send, sendImgs); err != nil {
		a.fail(err)
		return
	}
	a.flush()
}

func (a *Agent) checkpoint(said []Queued) {
	if a == a.hub.Dispatcher || len(said) == 0 {
		return
	}
	a.mu.Lock()
	c := checkoutOf(a.Meta)
	a.mu.Unlock()
	seq := 0
	if c != nil {
		seq = c.bump()
	}
	cp := a.takeCheckpoint()
	if c != nil {
		c.settle(seq, cp)
	}
	a.mu.Lock()
	first := firstCheckpoint(a.Meta.Checkpoints) == ""
	for range said {
		a.Meta.Checkpoints = append(a.Meta.Checkpoints, cp)
	}
	a.mu.Unlock()
	go a.hub.save()
	if first && cp != "" {
		a.hub.refreshChanges(a)
	}
}

func declineReason(msgs []Queued) string {
	var user, disp []string
	for _, q := range msgs {
		switch {
		case q.Text == "":
		case q.From == "dispatcher":
			disp = append(disp, q.Text)
		default:
			user = append(user, q.Text)
		}
	}
	var b strings.Builder
	if len(user) > 0 {
		b.WriteString("The user declined this. To tell you how to proceed, the user said:\n" + strings.Join(user, "\n\n"))
	} else {
		b.WriteString("Switchboard's dispatcher, an agent and not the user, declined this.")
	}
	if len(disp) > 0 {
		b.WriteString("\n\nTo tell you how to proceed, the dispatcher said:\n" + strings.Join(disp, "\n\n"))
	}
	return b.String()
}

func (a *Agent) takeCheckpoint() string {
	a.mu.Lock()
	m := a.Meta
	a.mu.Unlock()
	if a == a.hub.Dispatcher || m.Repo == "" {
		return ""
	}
	sha, err := checkpoint(m.Host, m.Cwd, checkpointRef(m.ID, len(m.Checkpoints)))
	if err != nil {
		log.Printf("checkpoint %s: %v", m.Title, err)
		return ""
	}
	return sha
}

func (a *Agent) Restore(n int, before string) error {
	a.mu.Lock()
	m, st := a.Meta, a.State
	a.mu.Unlock()
	if st == Working || st == Starting || st == NeedsYou {
		return fmt.Errorf("wait for the turn to finish, or interrupt it, before restoring files")
	}
	if n < 0 || n >= len(m.Checkpoints) || m.Checkpoints[n] == "" {
		return fmt.Errorf("there is no checkpoint for that message")
	}
	if err := restoreCheckpoint(m.Host, m.Cwd, m.Checkpoints[n]); err != nil {
		return err
	}
	a.mu.Lock()
	a.note = "[switchboard] The user restored the files in this folder to how they were just before their message \"" + oneLine(before) + "\". Every change made after that point, by you or anyone else, is gone. Check the files again before relying on what you did since."
	a.addEntry(Entry{Kind: EntryNote, Text: "Files restored to before “" + oneLine(before) + "”"})
	a.mu.Unlock()
	a.changed()
	a.hub.refreshChanges(a)
	return nil
}

func (a *Agent) running() bool {
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.p != nil
}

func (a *Agent) Interrupt() {
	if a.running() {
		a.drv.interrupt(a)
	}
}

func (a *Agent) Stop() {
	if a.hub == nil {
		a.halt()
		return
	}
	a.hub.wrapUp(a, "stopped", a.halt, true)
}

func (a *Agent) halt() {
	a.mu.Lock()
	p := a.p
	a.stopped, a.stopAsked = true, true
	a.Meta.ResumeAt = time.Time{}
	a.Meta.Held = false
	idle := p == nil && a.State != Ended
	if idle {
		a.State = Ended
		a.Activity = ""
	}
	var away pendingCleanup
	if ref := a.Meta.HostProc; ref != "" && a.hub != nil && hostState(a.Meta.Host) != host.Connected {
		away = pendingCleanup{Meta: a.Meta, Proc: ref}
		a.Meta.HostProc = ""
	}
	a.mu.Unlock()
	if away.Proc != "" {
		a.hub.queueCleanup(away)
	}
	if p != nil {
		p.stop()
	}
	if idle || away.Proc != "" {
		a.changed()
	}
}

func (a *Agent) release() {
	a.mu.Lock()
	p := a.p
	a.stopped = true
	a.mu.Unlock()
	if p != nil {
		p.closeInput()
	}
}

func (a *Agent) SetMode(mode string) error {
	a.mu.Lock()
	on, cwd, root := a.Meta.Host, a.Meta.Cwd, a.Meta.Repo
	a.mu.Unlock()
	var err error
	if root != "" {
		err = a.hub.checkPolicyModeAt(on, root, mode)
	} else {
		err = a.hub.checkPolicyMode(on, cwd, mode)
	}
	if err != nil {
		return err
	}
	a.mu.Lock()
	if a.Meta.About != nil && mode != "plan" {
		a.mu.Unlock()
		return nil
	}
	a.Meta.Mode = mode
	a.mu.Unlock()
	go a.hub.save()
	if a.running() {
		a.drv.setMode(a, mode)
	}
	a.changed()
	return nil
}

func (a *Agent) Answer(reqID string, allow, always bool, answers map[string]string) bool {
	return a.resolve(reqID, allow, always, answers, "")
}

func (a *Agent) Withdraw(reqID string) bool {
	return a.resolve(reqID, false, false, nil, withdrawnAskReason)
}

func (a *Agent) resolve(reqID string, allow, always bool, answers map[string]string, reason string) bool {
	a.mu.Lock()
	if a.Meta.Cloud != nil {
		a.mu.Unlock()
		return false
	}
	var p *Pending
	for i, q := range a.Pending {
		if q.ReqID == reqID {
			p = q
			a.Pending = append(a.Pending[:i:i], a.Pending[i+1:]...)
			break
		}
	}
	if p == nil {
		a.mu.Unlock()
		return false
	}
	betweenTurns := false
	if len(a.Pending) == 0 && a.State == NeedsYou {
		betweenTurns = a.askedFrom == Background || a.askedFrom == Done
		if betweenTurns {
			a.State, a.Activity = Background, ""
			a.settle()
		} else {
			a.State = Working
			a.Activity = "Thinking"
		}
	}
	a.mu.Unlock()
	a.changed()
	if p.decide != nil {
		p.decide(allow)
	} else {
		a.drv.answer(a, p, allow, always, answers, reason)
	}
	a.flush()
	if a.hub != nil && len(p.Questions) > 0 {
		a.hub.withdrawAsksAbout(p)
	}
	return true
}

func (a *Agent) event(fn func() bool) {
	a.mu.Lock()
	changed := fn()
	if len(a.Pending) > 0 {
		if a.State != NeedsYou {
			a.askedFrom = a.State
		}
		a.State = NeedsYou
		if len(a.Pending[0].Questions) > 0 {
			a.Activity = "Has a question"
		} else {
			a.Activity = strings.TrimSpace("Wants to run " + a.Pending[0].Tool)
		}
	}
	a.mu.Unlock()
	if changed {
		a.changed()
	}
}

func (a *Agent) live() {
	if a.State == Starting {
		a.State = Working
	}
}

func (a *Agent) say(text string) {
	if strings.TrimSpace(text) == "" {
		return
	}
	a.addEntry(Entry{Kind: EntryAssistant, Text: text})
	a.Activity = "Writing"
	a.live()
}

func (a *Agent) think() {
	a.Activity = "Thinking"
	if !a.replaying {
		a.station = "Think"
	}
	a.live()
}

func (a *Agent) toolStart(id, name, summary, station string) {
	e := Entry{ID: id, Kind: EntryTool, Tool: name, Text: summary}
	if !a.replaying {
		e.Start = time.Now()
	}
	a.toolIdx[id] = a.addEntry(e)
	a.Activity = strings.TrimSpace(name + " " + summary)
	if station == "Run" || station == "Test" {
		a.shellStart(id, summary)
	}
	if !a.replaying {
		a.station = station
	}
	a.live()
}

func (a *Agent) toolEnd(id, detail string, failed bool) bool {
	i, ok := a.toolIdx[id]
	if !ok {
		return false
	}
	a.Entries[i].Detail = trimLines(detail, 12, 1200)
	a.Entries[i].Failed = failed
	if !a.Entries[i].Start.IsZero() {
		a.Entries[i].End = time.Now()
	}
	a.Entries[i].Rev++
	if a.State == Working {
		a.Activity = "Thinking"
	}
	if !a.replaying {
		a.shellEnd(id)
		a.hub.changesSoon(a)
	}
	return true
}

func (a *Agent) claim(d []fileDiff) {
	for _, f := range d {
		p := joinOn(a.Meta.Host, a.Meta.Cwd, f.path)
		a.claims.Add(p, 0, "")
		for _, l := range f.changed {
			a.claims.Add(p, l.kind, l.text)
		}
	}
}

func (a *Agent) setDiff(id string, d []fileDiff) {
	if i, ok := a.toolIdx[id]; ok && len(d) > 0 {
		a.Entries[i].Diff = d
		a.claim(d)
		if !a.replaying {
			if a.edited == nil {
				a.edited = map[string]bool{}
			}
			for _, f := range d {
				a.edited[f.path] = true
			}
			a.hub.changesSoon(a)
		}
	}
}

const readOnlyRefusal = "This conversation is read-only. Switchboard refused this without asking the user. Do not try to change files or run commands; answer from what you can read."

func (a *Agent) ask(p *Pending) {
	if a.Meta.About != nil && len(p.Questions) == 0 {
		if a.replaying {
			a.replayDeny = append(a.replayDeny, p)
			return
		}
		go a.drv.answer(a, p, false, false, nil, readOnlyRefusal)
		return
	}
	if len(p.Questions) == 0 && !a.replaying && !p.screened && a.hub != nil && a != a.hub.Dispatcher && a.hub.scripts.has("before", "permission-request") {
		p.screened = true
		go a.screenAsk(p)
		return
	}
	a.Pending = append(a.Pending, p)
	if !a.replaying {
		go a.hub.alert(a)
		if a == a.hub.Dispatcher && len(p.Questions) > 0 {
			go a.hub.linkDispatcherAsk(p)
		}
	}
}

func (a *Agent) screenAsk(p *Pending) {
	if why := a.hub.scripts.screenAsk(a, p); why != "" {
		a.mu.Lock()
		a.addEntry(Entry{Kind: EntryNote, Text: "Your script denied " + promptLine(p) + ": " + why})
		a.mu.Unlock()
		a.changed()
		a.drv.answer(a, p, false, false, nil, "The user's script denied this: "+why)
		return
	}
	a.event(func() bool {
		a.ask(p)
		return true
	})
}

func (a *Agent) turnEnd(errText string) {
	if errText != "" {
		a.addEntry(Entry{Kind: EntryError, Text: errText})
	}
	a.shellDrop()
	compacted := a.compacting
	a.compacting = false
	if !compacted {
		a.idleFrom, a.idleCompacted = clock(), false
	}
	a.State = Done
	a.Activity = ""
	a.Pending = nil
	a.station = ""
	a.turn = ""
	a.turnMsgs = nil
	a.clearSubs()
	if a.hasBackground() {
		a.State = Background
	}
	if a.replaying {
		a.replayEnded = true
		return
	}
	go a.refreshBranch()
	if len(a.edited) > 0 {
		go a.noteEdits(slices.Collect(maps.Keys(a.edited)))
		a.edited = nil
	}
	if len(a.unread) > 0 {
		a.State, a.Activity, a.station = Working, "Thinking", "Think"
		a.TurnFrom = time.Now()
		a.Meta.TurnBy = turnSource(slices.Concat(a.unread...))
		if a.editing == 0 && len(a.queue) > 0 {
			go a.flush()
		}
		return
	}
	if a.editing == 0 && len(a.queue) > 0 {
		go a.flush()
		return
	}
	if compacted {
		go a.hub.flushReports()
		return
	}
	if a.State == Background {
		if userTurn(a.Meta.TurnBy) {
			return
		}
		go a.hub.report(a, "finished its turn"+turnByReport[a.Meta.TurnBy]+", "+strings.ToLower(waitingOn(a.subList())))
		return
	}
	a.Meta.Finished = clock()
	go a.hub.save()
	go a.hub.done(a)
}

func (a *Agent) hasBackground() bool {
	for _, s := range a.subs {
		if s.BG {
			return true
		}
	}
	return false
}

func (a *Agent) wake() {
	if a.State != Done && a.State != Background {
		return
	}
	a.State = Working
	a.Activity = "Thinking"
	a.TurnFrom = time.Now()
	a.Meta.TurnBy = "background"
	a.turnMsgs = nil
}

func (a *Agent) settle() {
	if a.State == Background && !a.hasBackground() {
		a.State = Done
	}
}

func (a *Agent) exited(p *proc, err error) {
	a.mu.Lock()
	if a.p != p {
		a.mu.Unlock()
		return
	}
	between := a.State == Done && len(a.Pending) == 0
	background := a.State == Background
	a.p = nil
	a.unread, a.turnMsgs = nil, nil
	a.Meta.HostProc = ""
	a.compacting = false
	a.effortSeen = ""
	a.station = ""
	a.turn = ""
	a.subs, a.subOrder = nil, nil
	a.costBase += a.procCost
	a.procCost = 0
	a.Pending = nil
	a.Activity = ""
	if p.reaped && !a.stopped {
		what := "between turns"
		if between {
			a.State = Done
		} else {
			a.State, what = Interrupted, "in the middle of its turn"
			if a.Meta.Last != "background" {
				a.Meta.Last = "interrupted"
			}
		}
		a.addEntry(Entry{Kind: EntryNote, Text: "The helper on " + hostLabel(a.Meta.Host) + " ended the agent " + what + " after it was quiet for its limit while Switchboard was away. A message resumes it."})
		if a.State == Interrupted {
			a.hub.noteInterrupted(a)
		}
	} else if p.lost && !a.stopped && between {
		a.State = Done
	} else if p.lost && !a.stopped {
		a.State = Interrupted
		what := "this turn"
		switch {
		case background:
			a.Meta.Last, what = "background", "its background work"
		case a.Meta.Last != "background":
			a.Meta.Last = "interrupted"
		}
		a.addEntry(Entry{Kind: EntryNote, Text: "The connection to " + hostLabel(a.Meta.Host) + " dropped, which ended " + what})
		a.hub.noteInterrupted(a)
	} else if err != nil && !a.stopped {
		a.State = Failed
		a.Err = strings.TrimSpace(p.stderr.String())
		if a.Err == "" {
			a.Err = err.Error()
		}
		a.addEntry(Entry{Kind: EntryError, Text: providerName(a.Meta.Provider) + " exited: " + a.Err})
	} else {
		a.State = Ended
	}
	waiting := len(a.queue) > 0 && a.sendAfterStop
	a.sendAfterStop = false
	if waiting {
		a.stopAsked = false
	}
	a.mu.Unlock()
	a.changed()
	if waiting {
		go a.flushQueued()
	}
}

func (a *Agent) subList() []Sub {
	var out []Sub
	for _, id := range a.subOrder {
		if s, ok := a.subs[id]; ok {
			out = append(out, *s)
		}
	}
	return out
}

func (a *Agent) dropSub(id string) {
	if s := a.subs[id]; s != nil && a.hub != nil {
		a.hub.scripts.event("sub-finished", a, map[string]any{"kind": kwv(s.Kind), "desc": s.Desc})
	}
	delete(a.subs, id)
	a.subOrder = slices.DeleteFunc(a.subOrder, func(x string) bool { return x == id })
}

func (a *Agent) clearSubs() {
	for id, s := range a.subs {
		if !s.BG {
			delete(a.subs, id)
		}
	}
	a.subOrder = slices.DeleteFunc(a.subOrder, func(id string) bool { return a.subs[id] == nil })
}

func (a *Agent) refreshBranch() {
	a.mu.Lock()
	needRepo, on, cwd := a.Meta.Repo == "", a.Meta.Host, a.Meta.Cwd
	a.mu.Unlock()
	if needRepo {
		if root := repoRoot(on, cwd); root != "" {
			a.mu.Lock()
			a.Meta.Repo = root
			a.mu.Unlock()
		}
	}
	b, err := opsOn(on).Branch(cwd)
	if err != nil {
		return
	}
	a.mu.Lock()
	meta := a.Meta
	a.mu.Unlock()
	conflicts, _ := mergeConflicts(meta)
	a.mu.Lock()
	same := a.Branch == b && slices.Equal(a.conflicts, conflicts)
	a.Branch, a.conflicts = b, conflicts
	a.mu.Unlock()
	if !same {
		a.changed()
	}
}

var testCmd = regexp.MustCompile(`(?i)\b(test|tests|pytest|jest|vitest|mocha|rspec|spec|go vet|lint|eslint|tsc|mypy|cargo check|cargo clippy|make check|ruff|golangci)\b`)

func commandStation(cmd string) string {
	if testCmd.MatchString(cmd) {
		return "Test"
	}
	return "Run"
}

func shortPath(p string) string {
	if home, err := os.UserHomeDir(); err == nil && strings.HasPrefix(p, home) {
		p = "~" + p[len(home):]
	}
	sep := string(filepath.Separator)
	parts := strings.Split(p, sep)
	if len(parts) > 4 {
		p = "…" + sep + strings.Join(parts[len(parts)-3:], sep)
	}
	return p
}

func oneLine(s string) string {
	s = strings.TrimSpace(s)
	if i := strings.IndexByte(s, '\n'); i >= 0 {
		s = s[:i] + " …"
	}
	if r := []rune(s); len(r) > 160 {
		s = string(r[:160]) + "…"
	}
	return s
}

func expandTabs(ln string) string {
	if !strings.Contains(ln, "\t") {
		return ln
	}
	var b strings.Builder
	col := 0
	for _, r := range ln {
		if r == '\t' {
			n := 8 - col%8
			b.WriteString(strings.Repeat(" ", n))
			col += n
			continue
		}
		b.WriteRune(r)
		col++
	}
	return b.String()
}

func trimLines(s string, lines, chars int) string {
	ls := strings.Split(strings.TrimRight(s, "\n "), "\n")
	for i, ln := range ls {
		ls[i] = expandTabs(ln)
	}
	cut := false
	if len(ls) > lines {
		ls, cut = ls[:lines], true
	}
	s = strings.Join(ls, "\n")
	if r := []rune(s); len(r) > chars {
		s, cut = string(r[:chars]), true
	}
	if cut {
		s += "\n…"
	}
	return s
}
