package main

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"log"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"sort"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/nullentropy/caution/wire"

	"switchboard/lisp"
	"switchboard/platform"
	"switchboard/uiscript"
)

const (
	scriptInit     = "init.clj"
	scriptDir      = "scripts"
	scriptMaxBytes = 64 << 10
	scriptMaxFiles = 32
	scriptFailsOff = 3
	scriptWait     = 2 * time.Second
	scriptLoadTime = 2 * time.Second
)

type scriptBudget struct {
	steps int
	time  time.Duration
}

var (
	budgetLoad    = scriptBudget{2_000_000, scriptLoadTime}
	budgetHandler = scriptBudget{1_000_000, time.Second}
	budgetFilter  = scriptBudget{200_000, 50 * time.Millisecond}
	budgetBadge   = scriptBudget{50_000, 20 * time.Millisecond}
)

var scriptEvents = map[string]string{
	"turn-end":       "a session finished its turn, failed or stopped with an error; :session and :outcome (:done, :failed or :error)",
	"needs-you":      "a session asks a question or wants permission; :session",
	"session-added":  "a session was added to the wall; :session",
	"state-changed":  "a session's state changed; :session, :from and :to",
	"goal-done":      "a goal was marked done; :goal and :by-user",
	"goal-reopened":  "a done goal was reopened; :goal and :by-user",
	"goal-removed":   "a goal and its sessions were removed; :goal and :by-user",
	"host-down":      "a host went offline; :host",
	"host-up":        "a host came back; :host",
	"overloaded":     "a machine became overloaded; :host (\"\" for this one) and :message",
	"recovered":      "a machine recovered from overload; :host and :message",
	"limit-hit":      "a session hit its usage limit; :session and :resumes-at",
	"limit-reset":    "a session is resuming after its usage limit reset; :session",
	"sub-started":    "a session started a subagent or background task; :session, :kind and :desc",
	"sub-finished":   "a session's subagent or background task finished; :session, :kind and :desc",
	"session-ending": "a session is being stopped, archived or removed; :session and :reason",
}

var scriptFilters = map[string]string{
	"start-session":      "before a session starts, from the dispatcher, the new-session bar or sb/start!",
	"permission-request": "before a session's permission prompt shows; {:session :tool :summary :input}; return (sb/deny \"why\") to refuse it for the user, anything else lets it ask. A script cannot allow a prompt",
	"report":             "before a line about a dispatcher or script session is sent to the dispatcher; {:session :text}; return a string to reword it or (sb/deny) to drop it",
	"notify":             "before a system notification; {:session :event :title :body}, :event is :need, :done or :fail; change :title or :body, or (sb/deny) to drop it",
	"send-message":       "before a message from you or the dispatcher reaches a session; {:session :from :text}, :from is :user or :dispatcher; return a string or {:text ...} to rewrite it. The feed marks a rewritten message and keeps the original one click away",
	"pr-draft":           "after a session drafts a commit message and pull request; {:session :title :body :commit}; change any of the three",
	"finish":             "before a finish step runs; {:session :step :files}, :step is :commit, :push, :open-pr or :merge, :files the uncommitted files; (sb/deny \"why\") stops it with that message",
	"pick-sprite":        "when a busy animation is picked for a session's turn; {:session :sprite :sprites}; return {:sprite name} with a name from :sprites",
}

var startWritable = []string{"operator", "host", "account", "goal", "title"}

type scriptFile struct{ name, path, text string }

type scriptReg struct {
	args    []string
	kind    string
	name    string
	label   string
	fn      any
	pos     lisp.Pos
	runs    int
	fails   int
	off     bool
	lastErr string
}

func (r *scriptReg) where() string { return fmt.Sprintf("%s:%d", r.pos.File, r.pos.Line) }

var humanEvents = map[string]string{
	"turn-end": "When a session finishes", "needs-you": "When a session needs you", "session-added": "When a session is added",
	"state-changed": "When a session changes state", "goal-done": "When a goal is done", "goal-reopened": "When a goal is reopened",
	"goal-removed": "When a goal is removed", "host-down": "When a host goes offline", "host-up": "When a host is back",
	"overloaded": "When a machine is overloaded", "recovered": "When a machine recovers", "limit-hit": "When a session hits a limit",
	"limit-reset": "When a limit resets", "sub-started": "When a helper task starts", "sub-finished": "When a helper task finishes",
	"session-ending": "When a session ends",
}

var humanFilters = map[string]string{
	"start-session": "Before a session starts", "permission-request": "Before a permission request",
	"report": "Before the dispatcher gets an update", "notify": "Before a notification",
	"send-message": "Before a message is sent", "pr-draft": "Pull request text",
	"finish": "Before a commit, push or merge", "pick-sprite": "Busy animation",
}

func humanDuration(name string) string {
	d, err := time.ParseDuration(name)
	if err != nil {
		return name
	}
	unit := func(n int64, one string) string {
		if n == 1 {
			return "every " + one
		}
		return fmt.Sprintf("every %d %ss", n, one)
	}
	switch {
	case d%time.Hour == 0:
		return unit(int64(d/time.Hour), "hour")
	case d%time.Minute == 0:
		return unit(int64(d/time.Minute), "minute")
	}
	return unit(int64(d/time.Second), "second")
}

func (r *scriptReg) human() string {
	switch r.kind {
	case "command":
		return "/" + r.name + " command"
	case "key":
		return keyHint(r.name) + " shortcut"
	case "badge":
		return r.name + " label on tiles"
	case "slot":
		return "Custom " + uiSlotNames[r.name]
	case "every":
		s := humanDuration(r.name)
		return strings.ToUpper(s[:1]) + s[1:]
	case "on":
		if h := humanEvents[r.name]; h != "" {
			return h
		}
	case "before":
		if h := humanFilters[r.name]; h != "" {
			return h
		}
	}
	return r.describe()
}

func (r *scriptReg) muteKey() string { return r.pos.File + "|" + r.describe() }

func (r *scriptReg) describe() string {
	switch r.kind {
	case "command":
		return "command /" + r.name
	case "key":
		return "key " + r.name
	case "badge":
		return "badge :" + r.name
	case "on":
		return "on :" + r.name
	case "every":
		return "every " + r.name
	case "slot":
		return "slot :" + r.name
	}
	return "before :" + r.name
}

type scriptEnv struct {
	repo   *repoScope
	in     *lisp.Interp
	regs   []*scriptReg
	stop   chan struct{}
	afters int
}

func (e *scriptEnv) find(kind, name string) *scriptReg {
	if e == nil {
		return nil
	}
	for _, r := range e.regs {
		if r.kind == kind && r.name == name {
			return r
		}
	}
	return nil
}

func (e *scriptEnv) all(kind, name string) []*scriptReg {
	if e == nil {
		return nil
	}
	var out []*scriptReg
	for _, r := range e.regs {
		if r.kind == kind && (name == "" || r.name == name) {
			out = append(out, r)
		}
	}
	return out
}

type scriptItem struct {
	kind, name, label, where string
	args                     []string
}

type scriptCall struct {
	gesture bool
	dry     bool
	canWait bool
	view    *View
	target  *Agent
	file    string
}

type fiber struct{ handed bool }

type denial struct{ why string }

func (d *denial) String() string { return "#<deny " + d.why + ">" }

type scriptHost struct {
	h    *Hub
	dir  string
	work chan func()

	mu      sync.Mutex
	off     string
	problem string
	items   []scriptItem
	badges  map[string][]tileFlag
	dirty   map[*Agent]bool
	kicked  bool
	stamp   string
	texts   map[string]string
	changes []scriptChange
	caused  map[string]string
	sends   []time.Time
	notes   []time.Time

	env       *scriptEnv
	loading   *scriptEnv
	call      *scriptCall
	lk        sync.Mutex
	cur       *fiber
	parked    int
	waiters   map[*Agent][]chan struct{}
	states    map[*Agent]State
	slotCache map[string]*uiscript.Node
	repos     map[string]*repoScript
	polling   atomic.Bool
	ignored   map[string]bool
	repoView  []repoInfo
	starts    []time.Time
	store     map[string]map[string]string
}

type scriptChange struct{ name, old, new string }

func newScriptHost(h *Hub, statePath string) *scriptHost {
	sh := &scriptHost{h: h, badges: map[string][]tileFlag{}, dirty: map[*Agent]bool{}, caused: map[string]string{}, texts: map[string]string{}, waiters: map[*Agent][]chan struct{}{}, states: map[*Agent]State{}}
	if statePath != "" {
		sh.dir = filepath.Dir(statePath)
	}
	return sh
}

func (sh *scriptHost) start() {
	if sh == nil || sh.dir == "" || sh.work != nil {
		return
	}
	sh.work = make(chan func(), 512)
	go sh.loop()
	sh.post(func() { sh.reload("start") })
}

func (sh *scriptHost) loop() {
	for f := range sh.work {
		sh.lk.Lock()
		fb := &fiber{}
		sh.cur = fb
		sh.safely(f)
		sh.cur = nil
		sh.lk.Unlock()
		if fb.handed {
			return
		}
	}
}

const scriptMaxParked = 16

func (sh *scriptHost) park(in *lisp.Interp, wait func() error) error {
	fb := sh.cur
	if fb == nil || sh.call == nil || !sh.call.canWait {
		return fmt.Errorf("sb/await works only in event handlers, commands, keys and timers")
	}
	if sh.parked >= scriptMaxParked {
		return fmt.Errorf("%d handlers are already waiting; the limit is %d", sh.parked, scriptMaxParked)
	}
	sh.parked++
	if !fb.handed {
		fb.handed = true
		go sh.loop()
	}
	st := in.Suspend()
	call := sh.call
	sh.cur = nil
	sh.lk.Unlock()
	err := wait()
	sh.lk.Lock()
	sh.cur, sh.call = fb, call
	in.Resume(st)
	sh.parked--
	return err
}

func (sh *scriptHost) safely(f func()) {
	defer func() {
		if r := recover(); r != nil {
			log.Printf("scripts: panic: %v", r)
		}
	}()
	f()
}

func (sh *scriptHost) post(f func()) bool {
	if sh == nil || sh.work == nil {
		return false
	}
	select {
	case sh.work <- f:
		return true
	default:
		log.Print("scripts: the queue is full; dropped a call")
		return false
	}
}

func scriptWaitFor[T any](sh *scriptHost, f func() T) (T, bool) {
	out := make(chan T, 1)
	var zero T
	if !sh.post(func() { out <- f() }) {
		return zero, false
	}
	select {
	case v := <-out:
		return v, true
	case <-time.After(scriptWait):
		return zero, false
	}
}

func (h *Hub) bootScripts(skip bool) {
	sh := h.scripts
	if sh == nil || sh.dir == "" {
		return
	}
	files, _, _ := sh.readFiles()
	h.mu.Lock()
	switch {
	case skip:
		sh.off = "Scripts are off because you held Shift at startup. Press Reload to turn them on."
	case len(files) == 0:
		h.scriptStarts = 0
	case h.scriptsOff:
		sh.off = scriptsOffNote
	case h.scriptStarts >= uiStartsToDrop:
		h.scriptsOff, h.scriptStarts = true, 0
		sh.off = scriptsOffNote
	default:
		h.scriptStarts++
	}
	off := sh.off
	h.mu.Unlock()
	h.save()
	if off == "" {
		sh.start()
	}
}

var scriptsOffNote = "Scripts are off because Switchboard quit twice right after starting. Fix the script, then press Reload."

func (h *Hub) scriptsStarted() {
	h.mu.Lock()
	was := h.scriptStarts
	h.scriptStarts = 0
	h.mu.Unlock()
	if was != 0 {
		h.save()
	}
}

func (sh *scriptHost) turnOn() {
	if sh == nil || sh.dir == "" {
		return
	}
	sh.h.mu.Lock()
	sh.h.scriptsOff, sh.h.scriptStarts = false, 0
	sh.h.mu.Unlock()
	sh.h.save()
	sh.mu.Lock()
	sh.off = ""
	sh.mu.Unlock()
	if sh.work == nil {
		sh.start()
		return
	}
	sh.post(func() { sh.reload("user") })
}

func (sh *scriptHost) readFiles() ([]scriptFile, string, error) {
	if sh.dir == "" {
		return nil, "", nil
	}
	var paths []string
	if _, err := os.Stat(filepath.Join(sh.dir, scriptInit)); err == nil {
		paths = append(paths, scriptInit)
	}
	more, _ := filepath.Glob(filepath.Join(sh.dir, scriptDir, "*.clj"))
	sort.Strings(more)
	for _, p := range more {
		paths = append(paths, filepath.Join(scriptDir, filepath.Base(p)))
	}
	if len(paths) > scriptMaxFiles {
		return nil, "", fmt.Errorf("there are %d script files; the limit is %d", len(paths), scriptMaxFiles)
	}
	var files []scriptFile
	var stamp strings.Builder
	for _, name := range paths {
		path := filepath.Join(sh.dir, name)
		st, err := os.Stat(path)
		if err != nil {
			continue
		}
		fmt.Fprintf(&stamp, "%s|%d|%d;", name, st.Size(), st.ModTime().UnixNano())
		if st.Size() > scriptMaxBytes {
			return nil, stamp.String(), fmt.Errorf("%s is %d bytes; the limit is %d", name, st.Size(), scriptMaxBytes)
		}
		b, err := os.ReadFile(path)
		if err != nil {
			return nil, stamp.String(), err
		}
		files = append(files, scriptFile{filepath.ToSlash(name), path, string(b)})
	}
	return files, stamp.String(), nil
}

func (sh *scriptHost) poll() {
	if sh == nil || sh.work == nil {
		return
	}
	sh.post(func() {
		_, stamp, _ := sh.readFiles()
		sh.mu.Lock()
		same := stamp == sh.stamp
		sh.mu.Unlock()
		if !same {
			sh.reload("disk")
		}
	})
}

func (sh *scriptHost) reload(why string) error {
	files, stamp, err := sh.readFiles()
	sh.mu.Lock()
	sh.stamp = stamp
	off := sh.off
	sh.mu.Unlock()
	if off != "" {
		return errors.New(off)
	}
	var env *scriptEnv
	var errs []string
	if err == nil {
		env, errs = sh.load(files)
	} else {
		errs = []string{err.Error()}
	}
	if len(errs) > 0 {
		sh.setProblem("A script has an error, so the last working version is still running. " + strings.Join(errs, "; "))
		return errors.New(strings.Join(errs, "; "))
	}
	texts := map[string]string{}
	for _, f := range files {
		texts[f.name] = f.text
	}
	sh.mu.Lock()
	var changed []scriptChange
	for _, name := range unionKeys(sh.texts, texts) {
		if sh.texts[name] != texts[name] {
			changed = append(changed, scriptChange{name, sh.texts[name], texts[name]})
		}
	}
	sh.texts = texts
	if why == "disk" && len(changed) > 0 {
		sh.changes = changed
	}
	sh.mu.Unlock()
	sh.swap(env)
	if why == "disk" && len(changed) > 0 {
		var names []string
		for _, c := range changed {
			names = append(names, c.name)
		}
		text := fmt.Sprintf("%s changed outside Switchboard and was reloaded. See what changed in Settings, Scripts.", strings.Join(names, " and "))
		if v := sh.h.mainView(); v != nil {
			v.s.Update(func() { v.toast(text) })
		}
	}
	return nil
}

func unionKeys(a, b map[string]string) []string {
	seen := map[string]bool{}
	var out []string
	for _, m := range []map[string]string{a, b} {
		for k := range m {
			if !seen[k] {
				seen[k] = true
				out = append(out, k)
			}
		}
	}
	sort.Strings(out)
	return out
}

func (sh *scriptHost) load(files []scriptFile) (*scriptEnv, []string) {
	env := &scriptEnv{in: lisp.New()}
	sh.install(env)
	env.in.MaxSteps, env.in.MaxTime = budgetLoad.steps, budgetLoad.time
	sh.loading = env
	sh.call = &scriptCall{dry: true}
	defer func() { sh.loading, sh.call = nil, nil }()
	for _, f := range files {
		sh.call.file = f.name
		if err := env.in.Load(f.name, f.text); err != nil {
			return nil, []string{err.Error()}
		}
	}
	sh.loading = nil
	return env, sh.dryRun(env)
}

func (sh *scriptHost) dryRun(env *scriptEnv) []string {
	var errs []string
	agents := slices.DeleteFunc(sh.h.Agents(), func(a *Agent) bool { return env.repo != nil && !env.repo.owns(a.Snapshot().Meta) })
	for _, r := range env.all("badge", "") {
		for _, a := range agents {
			if _, err := sh.badgeOf(env, r, a, true); err != nil {
				errs = append(errs, fmt.Sprintf("badge :%s for %s: %v", r.name, a.Snapshot().Meta.Title, err))
				break
			}
		}
	}
	if regs := env.all("slot", ""); len(regs) > 0 {
		data := uiData(sh.h, uiViewState{Columns: 3, Width: 1400})
		rows, _ := uiscript.Items(data["sessions"])
		for _, r := range regs {
			if !uiscript.SessionSlots[r.name] {
				if out := sh.renderSlot(env, r.name, data, nil, true); out.err != nil {
					errs = append(errs, out.err.Error())
				}
				continue
			}
			for _, row := range rows {
				if out := sh.renderSlot(env, r.name, data, row, true); out.err != nil {
					errs = append(errs, out.err.Error())
					break
				}
			}
		}
	}
	req := startReq{Title: "Dry run", Folder: sh.h.Settings().LastCwd, Prompt: "Dry run", By: "dispatcher"}
	for _, r := range env.all("before", "start-session") {
		if _, _, err := sh.runFilter(env, r, req, true); err != nil {
			errs = append(errs, err.Error())
		}
	}
	return errs
}

func (sh *scriptHost) swap(env *scriptEnv) {
	sh.stopTimers(sh.env)
	sh.env = env
	sh.startTimers(env)
	sh.mu.Lock()
	sh.problem = ""
	sh.mu.Unlock()
	sh.publish()
}

func (sh *scriptHost) publish() {
	muted := sh.h.Settings().ScriptsMuted
	var items []scriptItem
	for _, e := range sh.allEnvs() {
		for _, r := range e.regs {
			r.off = r.off || slices.Contains(muted, r.muteKey())
			items = append(items, scriptItem{r.kind, r.name, r.label, r.where(), r.args})
		}
	}
	sh.publishRepos()
	agents := sh.h.Agents()
	sh.mu.Lock()
	sh.items = items
	sh.slotCache = nil
	sh.badges = map[string][]tileFlag{}
	for _, a := range agents {
		sh.dirty[a] = true
	}
	sh.mu.Unlock()
	sh.runBadges()
	sh.h.each(func(v *View) {
		v.s.Update(func() {
			v.bindScriptKeys()
			v.drawBar()
			if v.loadUI() {
				v.applyUI()
			}
			if v.settings != nil {
				v.settings.refresh(v.hub.Settings())
			}
		})
	})
}

func (sh *scriptHost) setProblem(text string) {
	log.Print("scripts: " + text)
	sh.mu.Lock()
	sh.problem = text
	sh.mu.Unlock()
	sh.h.each(func(v *View) { v.s.Update(v.drawBar) })
}

func (sh *scriptHost) banner() string {
	if sh == nil {
		return ""
	}
	sh.mu.Lock()
	defer sh.mu.Unlock()
	if sh.off != "" {
		return sh.off
	}
	return sh.problem
}

func (sh *scriptHost) menu() []scriptItem {
	if sh == nil {
		return nil
	}
	sh.mu.Lock()
	defer sh.mu.Unlock()
	return slices.Clone(sh.items)
}

func (sh *scriptHost) lastChanges() []scriptChange {
	if sh == nil {
		return nil
	}
	sh.mu.Lock()
	defer sh.mu.Unlock()
	return slices.Clone(sh.changes)
}

func (sh *scriptHost) invoke(env *scriptEnv, r *scriptReg, b scriptBudget, call *scriptCall, args ...any) (any, error) {
	if r.off {
		return nil, fmt.Errorf("%s at %s is switched off until the scripts reload", r.describe(), r.where())
	}
	call.file = r.pos.File
	sh.call = call
	defer func() { sh.call = nil }()
	env.in.MaxSteps, env.in.MaxTime = b.steps, b.time
	r.runs++
	v, err := env.in.Apply(r.fn, args...)
	if err != nil {
		r.lastErr = err.Error()
		log.Printf("scripts: %s at %s: %s", r.describe(), r.where(), scriptTrace(err))
		return nil, err
	}
	return v, nil
}

func scriptTrace(err error) string {
	var le *lisp.Error
	if !errors.As(err, &le) || len(le.Trace) == 0 {
		return err.Error()
	}
	var b strings.Builder
	b.WriteString(err.Error())
	for _, p := range le.Trace {
		b.WriteString("\n  called from " + p.String())
	}
	return b.String()
}

func (sh *scriptHost) hookFailed(r *scriptReg, err error) {
	if err == nil {
		r.fails = 0
		return
	}
	r.fails++
	if r.fails >= scriptFailsOff && !r.off {
		r.off = true
		sh.setProblem(fmt.Sprintf("%s failed %d times, so it's paused until you reload. %v", r.human(), r.fails, err))
	}
}

func kwv(s string) any { return lisp.Keyword(s) }

func (sh *scriptHost) event(name string, a *Agent, extra map[string]any) {
	if sh == nil || sh.work == nil || a != nil && a == sh.h.Dispatcher {
		return
	}
	sh.post(func() {
		by, parent := "", ""
		if a != nil {
			sh.mu.Lock()
			if name == "turn-end" {
				by = sh.caused[a.Meta.ID]
				delete(sh.caused, a.Meta.ID)
			}
			sh.mu.Unlock()
		}
		regs := sh.env.all("on", name)
		if len(regs) == 0 {
			return
		}
		ev := lisp.MapOf(lisp.Keyword("event"), lisp.Keyword(name))
		if a != nil {
			snap := a.Snapshot()
			parent = snap.Meta.Parent
			ev = ev.Assoc(lisp.Keyword("session"), scriptSession(sh.h, a, snap))
		}
		for k, v := range extra {
			ev = ev.Assoc(lisp.Keyword(k), toLisp(v))
		}
		for _, r := range regs {
			if r.off || by != "" && by == r.pos.File || parent != "" && parent == scriptOrigin(r.pos.File) {
				continue
			}
			_, err := sh.invoke(sh.env, r, budgetHandler, &scriptCall{canWait: true}, ev)
			sh.hookFailed(r, err)
		}
	})
}

func (sh *scriptHost) touch(a *Agent) {
	if sh == nil || sh.work == nil {
		return
	}
	a.mu.Lock()
	st := a.State
	a.mu.Unlock()
	sh.mu.Lock()
	was, seen := sh.states[a]
	sh.states[a] = st
	watch := slices.ContainsFunc(sh.items, func(it scriptItem) bool { return it.kind == "on" && it.name == "state-changed" })
	has := slices.ContainsFunc(sh.items, func(it scriptItem) bool { return it.kind == "badge" })
	if !has {
		sh.mu.Unlock()
		if watch && seen && was != st {
			sh.event("state-changed", a, map[string]any{"from": kwv(stateKeyword(was)), "to": kwv(stateKeyword(st))})
		}
		return
	}
	if watch && seen && was != st {
		defer sh.event("state-changed", a, map[string]any{"from": kwv(stateKeyword(was)), "to": kwv(stateKeyword(st))})
	}
	sh.dirty[a] = true
	kick := !sh.kicked
	sh.kicked = true
	sh.mu.Unlock()
	if kick {
		time.AfterFunc(250*time.Millisecond, func() { sh.post(sh.runBadges) })
	}
}

func (sh *scriptHost) runBadges() {
	sh.mu.Lock()
	dirty := sh.dirty
	sh.dirty = map[*Agent]bool{}
	sh.kicked = false
	sh.mu.Unlock()
	for a := range dirty {
		var flags []tileFlag
		m := a.Snapshot().Meta
		for _, env := range sh.envsFor(&m) {
			for _, r := range env.all("badge", "") {
				if r.off {
					continue
				}
				f, err := sh.badgeOf(env, r, a, false)
				sh.hookFailed(r, err)
				if f != nil {
					flags = append(flags, *f)
				}
			}
		}
		sh.mu.Lock()
		old := sh.badges[a.Meta.ID]
		if len(flags) == 0 {
			delete(sh.badges, a.Meta.ID)
		} else {
			sh.badges[a.Meta.ID] = flags
		}
		sh.mu.Unlock()
		if !slices.Equal(old, flags) {
			sh.h.each(func(v *View) { v.agentChanged(a) })
		}
	}
}

func (sh *scriptHost) badgesFor(a *Agent) []tileFlag {
	if sh == nil {
		return nil
	}
	sh.mu.Lock()
	defer sh.mu.Unlock()
	return sh.badges[a.Meta.ID]
}

var badgeTones = map[string]string{"info": "$inkFaint", "good": "$stReady", "warn": "$stNeed", "bad": "$stFail"}

func (sh *scriptHost) badgeOf(env *scriptEnv, r *scriptReg, a *Agent, dry bool) (*tileFlag, error) {
	v, err := sh.invoke(env, r, budgetBadge, &scriptCall{dry: dry}, scriptSession(sh.h, a, a.Snapshot()))
	if err != nil {
		return nil, err
	}
	f := tileFlag{color: "$inkDim"}
	switch x := v.(type) {
	case nil:
		return nil, nil
	case string:
		f.text = x
	case *lisp.Map:
		text, _ := x.Get(lisp.Keyword("text"))
		tone, _ := x.Get(lisp.Keyword("tone"))
		tip, _ := x.Get(lisp.Keyword("tip"))
		s, ok := text.(string)
		if !ok || strings.TrimSpace(s) == "" {
			return nil, fmt.Errorf("badge :%s returned a map without :text", r.name)
		}
		f.text, f.tip = s, lisp.Str(tip)
		if tone != nil {
			c, ok := badgeTones[lisp.Str(scriptName(tone))]
			if !ok {
				return nil, fmt.Errorf("badge :%s has :tone %s; use :info, :good, :warn or :bad", r.name, lisp.Pr(tone))
			}
			f.color = c
		}
	default:
		return nil, fmt.Errorf("badge :%s returned a %s; return nil, a string or {:text ... :tone ...}", r.name, lisp.TypeName(v))
	}
	f.text = clip(strings.TrimSpace(oneLine(f.text)), 24)
	if f.tip == "" {
		f.tip = f.text
	}
	return &f, nil
}

func scriptName(v any) any {
	if k, ok := v.(lisp.Keyword); ok {
		return string(k)
	}
	return v
}

type startReq struct {
	Title, Folder, Host, Account, Goal, Operator, Agent, Prompt, Mode, By string
}

func (r startReq) toMap() *lisp.Map {
	return lisp.MapOf(
		lisp.Keyword("title"), r.Title, lisp.Keyword("folder"), r.Folder, lisp.Keyword("host"), r.Host,
		lisp.Keyword("account"), r.Account, lisp.Keyword("goal"), r.Goal, lisp.Keyword("operator"), r.Operator,
		lisp.Keyword("agent"), r.Agent, lisp.Keyword("prompt"), r.Prompt, lisp.Keyword("mode"), r.Mode,
		lisp.Keyword("by"), lisp.Keyword(r.By))
}

func (r *startReq) field(k string) *string {
	switch k {
	case "title":
		return &r.Title
	case "host":
		return &r.Host
	case "account":
		return &r.Account
	case "goal":
		return &r.Goal
	case "operator":
		return &r.Operator
	}
	return nil
}

func filterResult(in startReq, v any, r *scriptReg) (startReq, string, error) {
	switch x := v.(type) {
	case nil:
		return in, "", nil
	case *denial:
		return in, x.why, nil
	case *lisp.Map:
		out := in
		orig := in.toMap()
		for _, k := range x.Keys() {
			kw, ok := k.(lisp.Keyword)
			nv, _ := x.Get(k)
			ov, known := orig.Get(k)
			if !ok || !known {
				return in, "", fmt.Errorf("the :start-session filter at %s returned the unknown key %s", r.where(), lisp.Pr(k))
			}
			p := out.field(string(kw))
			if p == nil {
				if !lisp.Equal(nv, ov) {
					return in, "", fmt.Errorf("the :start-session filter at %s changed :%s; it can change only :operator, :host, :account, :goal and :title", r.where(), kw)
				}
				continue
			}
			switch s := nv.(type) {
			case nil:
				*p = ""
			case string:
				*p = strings.TrimSpace(s)
			default:
				return in, "", fmt.Errorf("the :start-session filter at %s set :%s to a %s; it must be a string or nil", r.where(), kw, lisp.TypeName(nv))
			}
		}
		return out, "", nil
	}
	return in, "", fmt.Errorf("the :start-session filter at %s returned a %s; return the request, nil, or (sb/deny \"why\")", r.where(), lisp.TypeName(v))
}

func (sh *scriptHost) runFilter(env *scriptEnv, r *scriptReg, req startReq, dry bool) (startReq, string, error) {
	v, err := sh.invoke(env, r, budgetFilter, &scriptCall{dry: dry}, req.toMap())
	if err != nil {
		return req, "", fmt.Errorf("the :start-session filter at %s failed: %v", r.where(), err)
	}
	return filterResult(req, v, r)
}

type filterOut struct {
	req  startReq
	deny string
	err  error
}

func (sh *scriptHost) filterStart(req startReq) (startReq, string, error) {
	if sh == nil || sh.work == nil {
		return req, "", nil
	}
	res, ok := scriptWaitFor(sh, func() filterOut {
		cur := req
		for _, env := range sh.startEnvs(req) {
			for _, r := range env.all("before", "start-session") {
				out, deny, err := sh.runFilter(env, r, cur, false)
				if err != nil {
					return filterOut{req, "", err}
				}
				if deny != "" {
					return filterOut{req, fmt.Sprintf("the :start-session script at %s refused it: %s", r.where(), deny), nil}
				}
				if env.repo != nil {
					out = mergeUnset(cur, out)
				}
				cur = out
			}
		}
		return filterOut{req: cur}
	})
	if !ok {
		return req, "", fmt.Errorf("the :start-session filter did not answer within %s", scriptWait)
	}
	return res.req, res.deny, res.err
}

func mergeUnset(bar, out startReq) startReq {
	merged := bar
	for _, k := range startWritable {
		if k == "host" {
			continue
		}
		if p := merged.field(k); *p == "" {
			*p = *out.field(k)
		}
	}
	return merged
}

type scriptWhyKey struct{}

func withScriptWhy(ctx context.Context, why string) context.Context {
	return context.WithValue(ctx, scriptWhyKey{}, why)
}

func scriptWhy(ctx context.Context) []string {
	if ctx == nil {
		return nil
	}
	if s, _ := ctx.Value(scriptWhyKey{}).(string); s != "" {
		return []string{s}
	}
	return nil
}

func (m *mcpServer) scriptStart(ctx context.Context, args map[string]any) (context.Context, error) {
	str := func(k string) string { s, _ := args[k].(string); return strings.TrimSpace(s) }
	req := startReq{Title: str("title"), Folder: str("folder"), Host: str("host"), Account: str("account"), Goal: str("goal"),
		Operator: str("operator"), Agent: str("agent"), Prompt: str("prompt"), Mode: str("permission_mode"), By: startParent(ctx)}
	out, deny, err := m.hub.scripts.filterStart(req)
	if err != nil {
		return withScriptWhy(ctx, err.Error()+", so it did not run"), nil
	}
	if deny != "" {
		return ctx, fmt.Errorf("not started: %s; tell the user", deny)
	}
	for _, k := range startWritable {
		if v := *out.field(k); v != *req.field(k) {
			if v == "" {
				delete(args, k)
			} else {
				args[k] = v
			}
		}
	}
	return ctx, nil
}

func (sh *scriptHost) barStart(req startReq) (startReq, error) {
	out, deny, err := sh.filterStart(req)
	if err != nil {
		sh.setProblem("Your new-session rule failed, so the session started without it. " + err.Error())
		return req, nil
	}
	if deny != "" {
		return req, errString(strings.ToUpper(deny[:1]) + deny[1:] + ".")
	}
	blank := req
	blank.Title = ""
	merged := mergeUnset(blank, out)
	if merged.Title == "" {
		merged.Title = req.Title
	}
	return merged, nil
}

func scriptSession(h *Hub, a *Agent, s Snapshot) *lisp.Map {
	m := s.Meta
	op := ""
	if o, ok := h.Settings().operator(m.Operator); ok {
		op = o.Name
	}
	waiting := ""
	if len(s.Pending) > 0 {
		waiting = strings.TrimSpace(s.Pending[0].Tool + " " + s.Pending[0].Summary)
	}
	quiet := int64(0)
	if !s.LastAt.IsZero() {
		quiet = int64(clock().Sub(s.LastAt).Seconds())
	}
	elapsed := int64(0)
	if (s.State == Working || s.State == Starting || s.State == NeedsYou) && !s.TurnFrom.IsZero() {
		elapsed = int64(clock().Sub(s.TurnFrom).Seconds())
	}
	kv := []any{
		"id", m.ID, "title", m.Title, "agent", providerOf(m), "goal", m.Goal, "goal-done", h.GoalDone(m.Goal),
		"folder", m.Cwd, "repo", m.Repo, "branch", s.Branch, "work-branch", m.WorkBranch, "worktree", m.Worktree,
		"state", lisp.Keyword(stateKeyword(s.State)), "activity", s.Activity, "cost", s.Cost, "waiting", waiting,
		"queued", int64(len(s.Queued)), "last-reply", oneLine(lastReply(s.Entries)), "host", m.Host, "account", m.Account,
		"operator", op, "mode", m.Mode, "model", m.Model, "effort", m.Effort, "parent", m.Parent,
		"ctx-used", int64(s.CtxUsed), "ctx-window", int64(s.CtxWindow), "subs", int64(len(s.Subs)), "elapsed", elapsed,
		"turn-by", m.TurnBy, "unseen", unseen(s), "quiet-seconds", quiet, "phase", lisp.Keyword(phaseOf(s)),
		"project", projectOf(m), "files-changed", int64(len(m.Touched)),
	}
	out := lisp.NewMap()
	for i := 0; i < len(kv); i += 2 {
		out = out.Assoc(lisp.Keyword(kv[i].(string)), kv[i+1])
	}
	return out
}

func stateKeyword(st State) string {
	return map[State]string{Ended: "ended", Starting: "starting", Working: "working", NeedsYou: "needs-you", Done: "done",
		Failed: "failed", Interrupted: "interrupted", Waiting: "waiting", Background: "background"}[st]
}

func (h *Hub) mainView() *View {
	h.mu.Lock()
	defer h.mu.Unlock()
	var some *View
	for v := range h.views {
		if v.native {
			return v
		}
		some = v
	}
	return some
}

var reservedKeys = struct {
	sync.Mutex
	m map[string]bool
}{m: map[string]bool{}}

func reserveKey(combo string) {
	if c, err := wire.Combo(combo); err == nil {
		reservedKeys.Lock()
		reservedKeys.m[c] = true
		reservedKeys.Unlock()
	}
}

func scriptCombo(spec string) (string, error) {
	var parts []string
	for _, p := range strings.Split(strings.ToLower(strings.TrimSpace(spec)), "+") {
		if p == "mod" {
			p = platform.ModKey
		}
		parts = append(parts, p)
	}
	combo := strings.Join(parts, "+")
	c, err := wire.Combo(combo)
	if err != nil {
		return "", fmt.Errorf("bad key %q: %v", spec, err)
	}
	if keyTaken(c) {
		return "", fmt.Errorf("%s is already a Switchboard shortcut", spec)
	}
	return combo, nil
}

func keyTaken(combo string) bool {
	c, err := wire.Combo(combo)
	if err != nil {
		return true
	}
	reservedKeys.Lock()
	defer reservedKeys.Unlock()
	return reservedKeys.m[c]
}

var commandName = regexp.MustCompile(`^[a-z][a-z0-9-]{0,31}$`)

func allowRate(list *[]time.Time, n int, per time.Duration) bool {
	now := time.Now()
	keep := (*list)[:0]
	for _, t := range *list {
		if now.Sub(t) < per {
			keep = append(keep, t)
		}
	}
	*list = keep
	if len(keep) >= n {
		return false
	}
	*list = append(*list, now)
	return true
}

func (sh *scriptHost) register(in *lisp.Interp, kind, name, label string, fn any) error {
	env := sh.loading
	if env == nil || env.in != in {
		return fmt.Errorf("sb/%s works only while the scripts load, at the top level of a file", map[string]string{"command": "defcommand", "key": "bind", "badge": "badge", "on": "on", "before": "before"}[kind])
	}
	switch fn.(type) {
	case *lisp.Fn, *lisp.Builtin:
	default:
		return fmt.Errorf("expected a function, got a %s", lisp.TypeName(fn))
	}
	if env.repo != nil {
		switch {
		case kind == "command":
			name = env.repo.name + "/" + name
		case kind == "before" && !repoFilters[name]:
			return fmt.Errorf("a repo script cannot use sb/before :%s; it can use :permission-request, :finish, :pr-draft and :start-session", name)
		case kind != "badge" && kind != "before":
			return fmt.Errorf("a repo script cannot register this; only your own init.clj can")
		}
	}
	if kind != "on" && kind != "before" {
		if old := env.find(kind, name); old != nil {
			return fmt.Errorf("%s is already defined at %s", old.describe(), old.where())
		}
	}
	env.regs = append(env.regs, &scriptReg{kind: kind, name: name, label: label, fn: fn, pos: in.CallPos()})
	return nil
}

func keywordArg(name string, v any) (string, error) {
	switch x := v.(type) {
	case lisp.Keyword:
		return string(x), nil
	case string:
		return x, nil
	}
	return "", fmt.Errorf("%s needs a keyword, got a %s", name, lisp.TypeName(v))
}

func nargs(name string, a []any, lo, hi int) error {
	if len(a) < lo || len(a) > hi {
		if lo == hi {
			return fmt.Errorf("%s takes %d arguments, got %d", name, lo, len(a))
		}
		return fmt.Errorf("%s takes %d to %d arguments, got %d", name, lo, hi, len(a))
	}
	return nil
}

func (sh *scriptHost) agentArg(name string, v any) (*Agent, error) {
	id := ""
	switch x := v.(type) {
	case string:
		id = x
	case *lisp.Map:
		got, _ := x.Get(lisp.Keyword("id"))
		id, _ = got.(string)
	}
	if id == "" {
		return nil, fmt.Errorf("%s needs a session or its id, got %s", name, lisp.Pr(v))
	}
	for _, a := range sh.h.Agents() {
		if a.Snapshot().Meta.ID == id {
			return a, nil
		}
	}
	return nil, fmt.Errorf("%s: no session on the wall has id %s", name, id)
}

func (sh *scriptHost) target() *Agent {
	if c := sh.call; c != nil && c.gesture {
		return c.target
	}
	v := sh.h.mainView()
	if v == nil || v.s == nil {
		return nil
	}
	got := make(chan *Agent, 1)
	v.s.Update(func() { got <- v.target() })
	select {
	case a := <-got:
		return a
	case <-time.After(300 * time.Millisecond):
		return nil
	}
}

func (sh *scriptHost) actView() *View {
	if c := sh.call; c != nil && c.view != nil {
		return c.view
	}
	return sh.h.mainView()
}

func (sh *scriptHost) dry() bool { return sh.call == nil || sh.call.dry }

func scriptOrigin(file string) string {
	return "script:" + strings.TrimSuffix(filepath.Base(file), ".clj")
}

func (sh *scriptHost) install(env *scriptEnv) {
	in := env.in
	h := sh.h
	scoped := func(ag *Agent) bool { return env.repo == nil || env.repo.owns(ag.Snapshot().Meta) }
	in.DefFn("sb/sessions", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/sessions", a, 0, 1); err != nil {
			return nil, err
		}
		var match *lisp.Map
		if len(a) == 1 && a[0] != nil {
			m, ok := a[0].(*lisp.Map)
			if !ok {
				return nil, fmt.Errorf("sb/sessions takes a map of fields to match")
			}
			match = m
		}
		out := lisp.Vector{}
		for _, ag := range h.Agents() {
			if !scoped(ag) {
				continue
			}
			s := scriptSession(h, ag, ag.Snapshot())
			if match == nil || !slices.ContainsFunc(match.Keys(), func(k any) bool {
				want, _ := match.Get(k)
				got, _ := s.Get(k)
				return !lisp.Equal(want, got)
			}) {
				out = append(out, s)
			}
		}
		return out, in.Charge(len(out) * 20)
	})
	in.DefFn("sb/session", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/session", a, 1, 1); err != nil {
			return nil, err
		}
		ag, err := sh.agentArg("sb/session", a[0])
		if err != nil || !scoped(ag) {
			return nil, nil
		}
		return scriptSession(h, ag, ag.Snapshot()), nil
	})
	in.DefFn("sb/goals", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/goals", a, 0, 0); err != nil {
			return nil, err
		}
		by := map[string]lisp.Vector{}
		var names []string
		for _, ag := range h.Agents() {
			s := ag.Snapshot()
			if g := s.Meta.Goal; g != "" {
				if _, ok := by[g]; !ok {
					names = append(names, g)
				}
				by[g] = append(by[g], scriptSession(h, ag, s))
			}
		}
		sort.Strings(names)
		out := lisp.Vector{}
		for _, n := range names {
			spent := 0.0
			for _, s := range by[n] {
				c, _ := s.(*lisp.Map).Get(lisp.Keyword("cost"))
				f, _ := c.(float64)
				spent += f
			}
			out = append(out, lisp.MapOf(lisp.Keyword("name"), n, lisp.Keyword("done"), h.GoalDone(n), lisp.Keyword("spent"), spent, lisp.Keyword("sessions"), by[n]))
		}
		return out, nil
	})
	in.DefFn("sb/target", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/target", a, 0, 0); err != nil {
			return nil, err
		}
		if sh.dry() {
			return nil, nil
		}
		ag := sh.target()
		if ag == nil || ag == h.Dispatcher || !scoped(ag) {
			return nil, nil
		}
		return scriptSession(h, ag, ag.Snapshot()), nil
	})
	in.DefFn("sb/defcommand", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/defcommand", a, 2, 3); err != nil {
			return nil, err
		}
		name, ok := a[0].(string)
		if !ok || !commandName.MatchString(name) || name == "cleanup" {
			return nil, fmt.Errorf("sb/defcommand needs a name of lowercase letters, digits and dashes, not %s", lisp.Pr(a[0]))
		}
		doc := ""
		var args []string
		if len(a) == 3 {
			opts, ok := a[1].(*lisp.Map)
			if !ok {
				return nil, fmt.Errorf("sb/defcommand takes a name, an optional {:doc \"...\" :args [:a :b]} map and a function")
			}
			d, _ := opts.Get(lisp.Keyword("doc"))
			doc = lisp.Str(d)
			if v, _ := opts.Get(lisp.Keyword("args")); v != nil {
				list, ok := v.(lisp.Vector)
				if !ok || len(list) == 0 || len(list) > 5 {
					return nil, fmt.Errorf("sb/defcommand :args takes a vector of one to five keywords")
				}
				for _, x := range list {
					args = append(args, lisp.Str(scriptName(x)))
				}
			}
		}
		if err := sh.register(in, "command", name, doc, a[len(a)-1]); err != nil {
			return nil, err
		}
		sh.loading.regs[len(sh.loading.regs)-1].args = args
		return nil, nil
	})
	in.DefFn("sb/bind", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/bind", a, 3, 3); err != nil {
			return nil, err
		}
		spec, ok1 := a[0].(string)
		label, ok2 := a[1].(string)
		if !ok1 || !ok2 || strings.TrimSpace(label) == "" {
			return nil, fmt.Errorf("sb/bind takes a key such as \"mod+shift+a\", a label and a function")
		}
		combo, err := scriptCombo(spec)
		if err != nil {
			return nil, err
		}
		return nil, sh.register(in, "key", combo, label, a[2])
	})
	in.DefFn("sb/badge", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/badge", a, 2, 2); err != nil {
			return nil, err
		}
		name, err := keywordArg("sb/badge", a[0])
		if err != nil {
			return nil, err
		}
		return nil, sh.register(in, "badge", name, "", a[1])
	})
	in.DefFn("sb/on", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/on", a, 2, 2); err != nil {
			return nil, err
		}
		name, err := keywordArg("sb/on", a[0])
		if err != nil {
			return nil, err
		}
		if _, ok := scriptEvents[name]; !ok {
			return nil, fmt.Errorf("sb/on has no event :%s; the events are %s", name, keywordList(scriptEvents))
		}
		return nil, sh.register(in, "on", name, "", a[1])
	})
	in.DefFn("sb/before", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/before", a, 2, 2); err != nil {
			return nil, err
		}
		name, err := keywordArg("sb/before", a[0])
		if err != nil {
			return nil, err
		}
		if _, ok := scriptFilters[name]; !ok {
			return nil, fmt.Errorf("sb/before has no filter :%s; the filters are %s", name, keywordList(scriptFilters))
		}
		return nil, sh.register(in, "before", name, "", a[1])
	})
	in.DefFn("sb/deny", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/deny", a, 0, 1); err != nil {
			return nil, err
		}
		why := "no reason given"
		if len(a) == 1 && lisp.Str(a[0]) != "" {
			why = lisp.Str(a[0])
		}
		return &denial{clip(oneLine(why), 300)}, nil
	})
	in.DefFn("sb/act", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/act", a, 1, 2); err != nil {
			return nil, err
		}
		name, err := keywordArg("sb/act", a[0])
		if err != nil {
			return nil, err
		}
		name = strings.ReplaceAll(name, "-", "_")
		kind, ok := uiscript.Actions[name]
		if !ok {
			return nil, fmt.Errorf("sb/act has no action :%s", name)
		}
		if (name == "allow" || name == "always") && (sh.call == nil || !sh.call.gesture) {
			return nil, fmt.Errorf("sb/act :%s works only from a key or a command you run; a script cannot allow a prompt on its own", name)
		}
		act := uiscript.Action{Action: name}
		switch kind {
		case uiscript.ArgSession:
			if len(a) < 2 {
				return nil, fmt.Errorf("sb/act :%s needs a session", name)
			}
			ag, err := sh.agentArg("sb/act", a[1])
			if err != nil {
				return nil, err
			}
			act.Session = ag.Snapshot().Meta.ID
		case uiscript.ArgGoal:
			if len(a) < 2 {
				return nil, fmt.Errorf("sb/act :%s needs a goal name", name)
			}
			act.Goal = lisp.Str(a[1])
		}
		if sh.dry() {
			return nil, nil
		}
		if v := sh.actView(); v != nil {
			v.s.Update(func() { uiDo(v, h, act) })
		}
		return nil, nil
	})
	in.DefFn("sb/toast!", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/toast!", a, 1, 1); err != nil {
			return nil, err
		}
		text := clip(strings.TrimSpace(lisp.Str(a[0])), 400)
		if text == "" || sh.dry() {
			return nil, nil
		}
		if v := sh.actView(); v != nil {
			v.s.Update(func() { v.toast(text) })
		}
		return nil, nil
	})
	in.DefFn("sb/notify!", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/notify!", a, 1, 2); err != nil {
			return nil, err
		}
		title, body := "Switchboard", lisp.Str(a[0])
		if len(a) == 2 {
			title, body = lisp.Str(a[0]), lisp.Str(a[1])
		} else if m, ok := a[0].(*lisp.Map); ok {
			for _, k := range m.Keys() {
				if n := lisp.Str(scriptName(k)); n != "title" && n != "body" {
					return nil, fmt.Errorf("sb/notify! takes {:title ... :body ...}; a notification cannot open a session, so :%s is not supported", n)
				}
			}
			title, body = mapStr(m, "title"), mapStr(m, "body")
		}
		if sh.dry() {
			return nil, nil
		}
		sh.mu.Lock()
		ok := allowRate(&sh.notes, 6, time.Minute)
		sh.mu.Unlock()
		if !ok {
			return nil, fmt.Errorf("sb/notify! is limited to 6 a minute")
		}
		go h.postOS(clip(oneLine(title), 80), clip(oneLine(body), 240))
		return nil, nil
	})
	in.DefFn("sb/send!", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/send!", a, 2, 2); err != nil {
			return nil, err
		}
		ag, err := sh.agentArg("sb/send!", a[0])
		if err != nil {
			return nil, err
		}
		text := strings.TrimSpace(lisp.Str(a[1]))
		switch {
		case text == "":
			return nil, fmt.Errorf("sb/send! needs text")
		case strings.HasPrefix(text, "[switchboard]"):
			return nil, fmt.Errorf("sb/send! cannot send a message that starts with [switchboard]")
		case len(text) > 20000:
			return nil, fmt.Errorf("sb/send! text is %d bytes; the limit is 20000", len(text))
		}
		if sh.dry() {
			return nil, nil
		}
		sh.mu.Lock()
		ok := allowRate(&sh.sends, 10, time.Minute)
		if ok {
			sh.caused[ag.Snapshot().Meta.ID] = sh.call.file
		}
		sh.mu.Unlock()
		if !ok {
			return nil, fmt.Errorf("sb/send! is limited to 10 messages a minute")
		}
		origin := scriptOrigin(sh.call.file)
		go func() {
			ag.SendFrom(text, origin)
			h.report(ag, "got a message from the user's script "+strings.TrimPrefix(origin, "script:"))
		}()
		return nil, nil
	})
	logLine := func(in *lisp.Interp, a []any) (any, error) {
		parts := make([]string, len(a))
		for i, x := range a {
			parts[i] = lisp.Str(x)
		}
		log.Printf("script %s: %s", in.CallPos(), clip(strings.Join(parts, " "), 2000))
		return nil, nil
	}
	in.DefFn("sb/log", logLine)
	in.DefFn("println", logLine)
	sh.installWork(env)
	sh.installMore(env)
	sh.installSlots(env)
	sh.installRead(env)
}

func keywordList(m map[string]string) string {
	var out []string
	for k := range m {
		out = append(out, ":"+k)
	}
	sort.Strings(out)
	return strings.Join(out, ", ")
}

func (sh *scriptHost) runGesture(v *View, kind, name string, given []string, target *Agent) {
	sh.post(func() {
		env, r := sh.findReg(kind, name)
		if r == nil {
			return
		}
		var args []any
		for _, g := range given {
			args = append(args, g)
		}
		_, err := sh.invoke(env, r, budgetHandler, &scriptCall{gesture: true, canWait: true, view: v, target: target}, args...)
		if err != nil {
			text := fmt.Sprintf("%s failed: %v", r.describe(), err)
			v.s.Update(func() { v.toast(text) })
		}
	})
}

func (sh *scriptHost) promptNote() string {
	items := sh.menu()
	if len(items) == 0 {
		return ""
	}
	var parts []string
	for _, it := range items {
		r := scriptReg{kind: it.kind, name: it.name}
		parts = append(parts, r.describe()+" ("+it.where+")")
	}
	return "\nThe user's scripts are loaded with: " + strings.Join(parts, "; ") + ". A before :start-session script can change the operator, host, account, goal and title of a session you start, or refuse it."
}

func (sh *scriptHost) fileExists(name string) bool {
	_, err := os.Stat(filepath.Join(sh.dir, filepath.FromSlash(name)))
	return !errors.Is(err, fs.ErrNotExist)
}
