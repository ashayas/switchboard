package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"log"
	"maps"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"sort"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"switchboard/host"
	"switchboard/hostd"
	"switchboard/repo"
	"switchboard/sys"
	"switchboard/update"
)

type Settings struct {
	Theme             string                       `json:"theme"`
	Sounds            bool                         `json:"sounds"`
	Mode              string                       `json:"mode"`
	Model             string                       `json:"model"`
	Effort            string                       `json:"effort,omitempty"`
	Provider          string                       `json:"provider,omitempty"`
	WindowW           int                          `json:"windowW,omitempty"`
	WindowH           int                          `json:"windowH,omitempty"`
	Maximized         bool                         `json:"maximized,omitempty"`
	SidebarW          int                          `json:"sidebarW,omitempty"`
	LastCwd           string                       `json:"lastCwd"`
	Themes            map[string]map[string]string `json:"themes,omitempty"`
	ThemeLooks        map[string]themeLook         `json:"themeLooks,omitempty"`
	UpdatesOff        bool                         `json:"updatesOff,omitempty"`
	MenuBar           bool                         `json:"menuBar,omitempty"`
	IdleOff           bool                         `json:"idleOff,omitempty"`
	Chrome            bool                         `json:"chrome,omitempty"`
	NotifyOff         []string                     `json:"notifyOff,omitempty"`
	Finish            bool                         `json:"finish,omitempty"`
	Sprites           map[string]SpriteDef         `json:"sprites,omitempty"`
	SpritesOff        []string                     `json:"spritesOff,omitempty"`
	Interfaces        map[string]json.RawMessage   `json:"interfaces,omitempty"`
	Interface         string                       `json:"interface,omitempty"`
	SettingsTab       string                       `json:"settingsTab,omitempty"`
	SessionCap        int                          `json:"sessionCap,omitempty"`
	NoSessionCap      bool                         `json:"noSessionCap,omitempty"`
	GoalCapUSD        float64                      `json:"goalCapUSD,omitempty"`
	Hosts             []HostConfig                 `json:"hosts,omitempty"`
	Accounts          []Account                    `json:"accounts,omitempty"`
	DispatcherAccount string                       `json:"dispatcherAccount,omitempty"`
	DispatcherHost    string                       `json:"dispatcherHost,omitempty"`
	Cloud             CloudSettings                `json:"cloud,omitzero"`
	Operators         []Operator                   `json:"operators,omitempty"`
	CleanUp           string                       `json:"cleanUp,omitempty"`
	Worktrees         string                       `json:"worktrees,omitempty"`
	ApprovedFolders   []HostFolder                 `json:"approvedFolders,omitempty"`
	RepoScripts       []RepoScriptOK               `json:"repoScripts,omitempty"`
	ScriptsMuted      []string                     `json:"scriptsMuted,omitempty"`
	LastVersion       string                       `json:"lastVersion,omitempty"`
}

func (s Settings) cleanArchives() bool { return s.CleanUp != "remove" }

type Operator struct {
	ID          string    `json:"id"`
	Name        string    `json:"name"`
	Color       string    `json:"color,omitempty"`
	Icon        string    `json:"icon,omitempty"`
	Specialty   string    `json:"specialty,omitempty"`
	Personality string    `json:"personality,omitempty"`
	Biases      string    `json:"biases,omitempty"`
	Agency      string    `json:"agency,omitempty"`
	AutoPick    bool      `json:"autoPick,omitempty"`
	Provider    string    `json:"provider,omitempty"`
	Model       string    `json:"model,omitempty"`
	Effort      string    `json:"effort,omitempty"`
	Account     string    `json:"account,omitempty"`
	Host        string    `json:"host,omitempty"`
	Created     time.Time `json:"created"`
}

type saved struct {
	Settings     Settings             `json:"settings"`
	Sessions     []Meta               `json:"sessions"`
	Dispatcher   *Meta                `json:"dispatcher,omitempty"`
	DoneGoals    []string             `json:"doneGoals,omitempty"`
	DoneAt       map[string]time.Time `json:"doneAt,omitempty"`
	UIStarts     int                  `json:"uiStarts,omitempty"`
	ScriptStarts int                  `json:"scriptStarts,omitempty"`
	ScriptsOff   bool                 `json:"scriptsOff,omitempty"`
	Drafts       map[string]string    `json:"drafts,omitempty"`
	BarDraft     string               `json:"barDraft,omitempty"`
	Cleanups     []pendingCleanup     `json:"cleanups,omitempty"`
	Limits       map[string]Limits    `json:"limits,omitempty"`
	Archived     []Meta               `json:"archived,omitempty"`
}

type Hub struct {
	bins map[string]string
	path string

	mu        sync.Mutex
	settings  Settings
	agents    []*Agent
	archived  []*Agent
	doneGoals map[string]time.Time
	views     map[*View]struct{}
	saveMu    sync.Mutex

	launchUpdateFailure string

	Dispatcher    *Agent
	disp          dispCheck
	reports       []string
	reportTimer   *time.Timer
	reportedAt    time.Time
	cmds          map[string][]slashCmd
	claudeModels  []string
	limits        map[string]Limits
	limitWhy      map[string]string
	logins        map[string]Login
	usageReading  map[string]bool
	watchingUsage atomic.Bool
	quitting      atomic.Bool
	idleRestart   atomic.Bool
	restarting    atomic.Bool
	procMu        sync.Mutex
	procs         map[*os.Process]struct{}
	interrupted   []*Agent
	updateTag     string
	updateAsked   bool
	restart       func() error
	updater       *update.Updater
	stageMu       sync.Mutex
	mcp           *mcpServer
	browser       *browserHost
	uiStarts      int
	uiSkip        bool
	scripts       *scriptHost
	scriptStarts  int
	scriptsOff    bool
	drafts        map[*Agent]Draft
	barDraft      Draft
	draftSave     *time.Timer
	demo          bool
	sample        bool
	firstRun      atomic.Bool
	slotMu        sync.Mutex
	holding       atomic.Bool
	cloudPolling  atomic.Bool
	local         *host.Local
	hostConfs     map[string]HostConfig
	hostQueue     map[string][]func()
	dropped       map[string][]*Agent
	hostModels    map[string]map[string][]string
	oldHelpers    map[string]*hostd.Host
	oldDials      map[string]*sync.Mutex
	hostRetry     *time.Timer
	applyMu       sync.Mutex
	cleanups      []pendingCleanup
	link          *installLink
	hostDown      map[string]bool
}

func newHub(bins map[string]string, path string) *Hub {
	h := &Hub{bins: bins, path: path, views: map[*View]struct{}{}, doneGoals: map[string]time.Time{}, procs: map[*os.Process]struct{}{},
		settings: Settings{Theme: "Graphite", Sounds: true, Mode: "default"}, hostQueue: map[string][]func(){}}
	h.local = &host.Local{Starter: h.start, Reaped: h.reaped}
	h.scripts = newScriptHost(h, path)
	if path != "" {
		_ = os.Chmod(filepath.Dir(path), 0o700)
		_ = os.Chmod(path, 0o600)
	}
	b, err := os.ReadFile(path)
	h.firstRun.Store(path != "" && errors.Is(err, fs.ErrNotExist))
	if path != "" && err == nil {
		var s saved
		if err := json.Unmarshal(b, &s); err != nil {
			log.Printf("read %s: %v", path, err)
		} else {
			h.settings = keepCustomSprites(s.Settings)
			for _, c := range s.Cleanups {
				h.queueCleanupLoaded(c)
			}
			h.uiStarts = s.UIStarts
			h.scriptStarts, h.scriptsOff = s.ScriptStarts, s.ScriptsOff
			h.limits = s.Limits
			h.drafts = map[*Agent]Draft{}
			h.barDraft = Draft{Text: s.BarDraft}
			for _, g := range s.DoneGoals {
				h.doneGoals[g] = s.DoneAt[g]
			}
			if s.Dispatcher != nil {
				s.Dispatcher.Archived = time.Time{}
				h.Dispatcher = newAgent(h, *s.Dispatcher)
				if t := s.Drafts[s.Dispatcher.ID]; t != "" {
					h.drafts[h.Dispatcher] = Draft{Text: t}
				}
			}
			for _, m := range s.Sessions {
				a := newAgent(h, m)
				switch {
				case m.Launched && m.Host == "":
					a.drv.history(a)
				case m.HostProc != "":
					h.queueOnHost(m.Host, func() { h.adopt(a) })
				case m.Launched:
					h.queueOnHost(m.Host, func() { h.lateHistory(a) })
				}
				a.State = restoredState(m.Last)
				if m.Cloud != nil && m.Cloud.Kind == "claude" {
					a.restoreCloud()
				}
				a.lastAtQuit = m.Last
				if m.HostProc != "" {
					a.State, a.Activity = Working, "Reconnecting to "+m.Host
				}
				if m.Held {
					a.enqueueWith(m.Brief, "dispatcher", nil)
					h.holding.Store(true)
				}
				if a.State == Interrupted {
					h.interrupted = append(h.interrupted, a)
				}
				go a.refreshBranch()
				h.agents = append(h.agents, a)
				if t := s.Drafts[m.ID]; t != "" {
					h.drafts[a] = Draft{Text: t}
				}
			}
			for _, m := range s.Archived {
				if s.Dispatcher != nil && m.ID == s.Dispatcher.ID {
					continue
				}
				h.archived = append(h.archived, newAgent(h, m))
			}
		}
	}
	if h.settings.Theme == "" {
		h.settings.Theme = "Graphite"
	}
	if h.Dispatcher == nil {
		home, _ := os.UserHomeDir()
		h.Dispatcher = newAgent(h, Meta{ID: newID(), Title: "Dispatcher", Cwd: home, Mode: "default", Created: time.Now()})
	}
	fixDispatcherPlace(&h.settings)
	if d := h.Dispatcher; d.Meta.Host != h.settings.DispatcherHost {
		d.Meta.ID, d.Meta.Thread, d.Meta.Launched, d.Meta.HostProc = newID(), "", false, ""
		d.Meta.Cwd = dispatcherHome(h.settings.DispatcherHost)
	}
	h.Dispatcher.Meta.Host, h.Dispatcher.Meta.Account = h.settings.DispatcherHost, h.settings.DispatcherAccount
	h.restoreDispatcher()
	return h
}

func (h *Hub) Agents() []*Agent {
	h.mu.Lock()
	defer h.mu.Unlock()
	return append([]*Agent(nil), h.agents...)
}

func (h *Hub) Settings() Settings {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.settings
}

func (h *Hub) UpdateSettings(fn func(*Settings)) { h.updateSettings(fn, false) }

func (h *Hub) UseUI(fn func(*Settings)) { h.updateSettings(fn, true) }

func (h *Hub) updateSettings(fn func(*Settings), endSkip bool) {
	h.mu.Lock()
	accounts := accountsOf(h.settings)
	fn(&h.settings)
	fixDispatcherPlace(&h.settings)
	accountsChanged := accounts != accountsOf(h.settings)
	if endSkip {
		h.uiSkip = false
	}
	h.mu.Unlock()
	h.placeDispatcher()
	h.save()
	if h.hostConfs != nil {
		go h.applyHosts()
	}
	if accountsChanged && h.watchingUsage.Load() {
		h.readAllClaudeLimits()
	}
	h.each(func(v *View) { v.settingsChanged() })
}

func (h *Hub) SetDispatcherModel(model string) {
	d := h.Dispatcher
	d.mu.Lock()
	d.Meta.Model = model
	d.mu.Unlock()
	h.save()
	d.changed()
}

func (h *Hub) dispatcherModelChoices() ([]string, int) {
	model := h.Dispatcher.Snapshot().Meta.Model
	names := append([]string{"Default"}, h.models(providerOf(h.Dispatcher.Snapshot().Meta))...)
	if model != "" && indexOf(names, model) == 0 && names[0] != model {
		names = append(names, model)
	}
	return names, indexOf(names, model)
}

func (h *Hub) RepoBusy(on, dir string) bool {
	root := repoRoot(on, dir)
	if root == "" {
		return false
	}
	for _, a := range h.Agents() {
		if m := a.Snapshot().Meta; m.Host == on && m.Repo == root {
			return true
		}
	}
	return false
}

func (h *Hub) New(m Meta, worktree bool) (*Agent, error) {
	if m.Title == "" {
		m.Title = filepath.Base(m.Cwd)
	}
	if m.Cloud == nil {
		if err := h.checkPolicyMode(m.Host, m.Cwd, m.Mode); err != nil {
			return nil, err
		}
	}
	m.ID, m.Created = newID(), time.Now()
	if m.Provider == "claude" {
		m.Provider = ""
	}
	cwd := m.Cwd
	m.Repo = repoRoot(m.Host, m.Cwd)
	note := ""
	if worktree && m.Repo != "" {
		home := worktreeHome(m.Host)
		if home == "" {
			return nil, fmt.Errorf("%s: %w", m.Host, host.ErrOffline)
		}
		w, err := opsOn(m.Host).AddWorktree(m.Cwd, home, slug(m.Title)+"-"+m.ID[:4], m.Base)
		if err != nil {
			return nil, err
		}
		m.Cwd, m.WorkBranch, m.Worktree = w.Path, w.Branch, w.Top
		note = w.Note
	}
	a := newAgent(h, m)
	if note != "" {
		a.startNote = note
		a.addEntry(Entry{Kind: EntryNote, Text: note})
	}
	if m.Worktree != "" {
		a.settingUp, a.State, a.Activity = true, Starting, "Setting up"
		go a.setUp()
	}
	h.mu.Lock()
	h.agents = append(h.agents, a)
	if m.Host == "" {
		h.settings.LastCwd = cwd
	}
	h.mu.Unlock()
	h.reopenGoal(m.Goal)
	if r, ok := h.operatorRunFor(a.Snapshot().Meta); ok {
		r.logStart()
	}
	go a.refreshBranch()
	h.save()
	h.each(func(v *View) { v.agentAdded(a) })
	h.scripts.event("session-added", a, nil)
	return a, nil
}

func (a *Agent) setUp() {
	m := a.Snapshot().Meta
	in := repo.SetupIn{Repo: m.Repo, Top: m.Worktree, Copy: []string{".claude/settings.local.json"}}
	var out repo.SetupOut
	if p, err := readPolicy(m.Host, m.Repo); err != nil {
		out.Err = err.Error()
	} else {
		in.Copy = append(in.Copy, p.Worktree.Copy...)
		in.Command = p.Worktree.Setup
	}
	if out.Err == "" {
		out = opsOn(m.Host).SetupWorktree(in)
	}
	a.mu.Lock()
	a.settingUp = false
	a.Meta.SetupIgnored = out.Ignored
	if a.State == Starting && a.p == nil {
		a.State, a.Activity = Ended, ""
	}
	if out.Err != "" {
		text, note := "Worktree setup failed: "+out.Err+".", "[switchboard] Setting up this worktree failed: "+out.Err+". It may be missing files or dependencies."
		if out.Tail != "" {
			text += "\n" + out.Tail
			note += " The output ended with:\n" + out.Tail
		}
		a.addEntry(Entry{Kind: EntryError, Text: text})
		if a.note != "" {
			note = a.note + "\n\n" + note
		}
		a.note = note
	}
	held := a.Meta.Held
	a.mu.Unlock()
	a.changed()
	a.hub.save()
	if !held {
		a.flushQueued()
	}
}

func sessionFolder(m Meta) string {
	if m.WorkBranch != "" && m.Repo != "" {
		return m.Repo
	}
	return m.Cwd
}

func (h *Hub) recentFolders(first string) []string {
	var metas []Meta
	for _, a := range h.Agents() {
		metas = append(metas, a.Snapshot().Meta)
	}
	sort.SliceStable(metas, func(i, j int) bool { return metas[i].Created.After(metas[j].Created) })
	var out []string
	seen := map[string]bool{}
	add := func(p string) {
		if p != "" && !seen[p] {
			seen[p] = true
			out = append(out, p)
		}
	}
	add(first)
	add(h.Settings().LastCwd)
	for _, m := range metas {
		if m.Host == "" {
			add(sessionFolder(m))
		}
	}
	return out
}

func titleFrom(prompt, dir string) string {
	for _, line := range strings.Split(prompt, "\n") {
		if line = strings.TrimSpace(line); line != "" {
			return clip(line, 40)
		}
	}
	return filepath.Base(dir)
}

func (h *Hub) Remove(a *Agent, dropWorktree bool) {
	if a == h.Dispatcher {
		return
	}
	if dropWorktree && h.worktreeHeir(a, a.Snapshot().Meta) != nil {
		dropWorktree = false
	}
	h.wrapUp(a, "removed", func() { h.remove(a, dropWorktree) }, false)
}

func (h *Hub) worktreeHeir(a *Agent, m Meta) *Agent {
	if m.Worktree == "" {
		return nil
	}
	for _, o := range append(h.Agents(), h.Archived()...) {
		if om := o.Snapshot().Meta; o != a && om.Host == m.Host && withinOn(m.Host, m.Worktree, om.Cwd) {
			return o
		}
	}
	return nil
}

func (h *Hub) remove(a *Agent, dropWorktree bool) {
	proc := a.Snapshot().Meta.HostProc
	a.halt()
	meta := a.Snapshot().Meta
	if heir := h.worktreeHeir(a, meta); heir != nil {
		dropWorktree = false
		heir.mu.Lock()
		if heir.Meta.Worktree == "" {
			heir.Meta.Worktree, heir.Meta.WorkBranch, heir.Meta.SetupIgnored = meta.Worktree, meta.WorkBranch, slices.Clone(meta.SetupIgnored)
		}
		heir.mu.Unlock()
		heir.changed()
	}
	if meta.Host != "" && hostState(meta.Host) != host.Connected {
		h.queueCleanup(pendingCleanup{Meta: meta, Proc: proc, Remove: true, Worktree: dropWorktree})
		dropWorktree = false
	} else if meta.Repo != "" {
		dropCheckpoints(meta.Host, meta.Repo, meta.ID)
	}
	if dir := imageStoreDir(h, meta.ID); dir != "" {
		_ = os.RemoveAll(dir)
	}
	if meta.Host != "" {
		if c := transcriptCache(meta); c != "" {
			_ = os.Remove(c)
		}
	}
	if dropWorktree {
		if err := removeWorktree(meta); err != nil {
			log.Printf("remove worktree %s: %v", meta.Worktree, err)
		}
	}
	h.mu.Lock()
	h.agents = slices.DeleteFunc(h.agents, func(x *Agent) bool { return x == a })
	wasArchived := slices.Contains(h.archived, a)
	h.archived = slices.DeleteFunc(h.archived, func(x *Agent) bool { return x == a })
	delete(h.drafts, a)
	m, br := h.mcp, h.browser
	h.mu.Unlock()
	if m != nil {
		m.forget(a)
	}
	if br != nil {
		go br.close(a)
	}
	h.forgetChanges(a)
	h.save()
	h.each(func(v *View) {
		v.agentRemoved(a)
		if wasArchived {
			v.archivedChanged()
		}
	})
}

func (h *Hub) GoalDone(name string) bool {
	h.mu.Lock()
	defer h.mu.Unlock()
	_, ok := h.doneGoals[name]
	return name != "" && ok
}

func (h *Hub) GoalDoneAt(name string) time.Time {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.doneGoals[name]
}

func (h *Hub) goalSessions(name string) []*Agent {
	if name == "" {
		return nil
	}
	var out []*Agent
	for _, a := range h.Agents() {
		if a.Snapshot().Meta.Goal == name {
			out = append(out, a)
		}
	}
	return out
}

func (h *Hub) SetGoalDone(name string, done bool, byUser bool) bool {
	if name == "" {
		return false
	}
	h.mu.Lock()
	_, was := h.doneGoals[name]
	changed := was != done
	if h.doneGoals == nil {
		h.doneGoals = map[string]time.Time{}
	}
	switch {
	case done && !was:
		h.doneGoals[name] = time.Now()
	case !done:
		delete(h.doneGoals, name)
	}
	h.mu.Unlock()
	if !changed {
		return false
	}
	list := h.goalSessions(name)
	if done {
		for _, a := range list {
			h.wrapUp(a, "goal done", a.halt, false)
		}
	}
	h.save()
	h.each(func(v *View) { v.goalsChanged() })
	if done {
		h.scripts.event("goal-done", nil, map[string]any{"goal": name, "by-user": byUser})
	} else {
		h.scripts.event("goal-reopened", nil, map[string]any{"goal": name, "by-user": byUser})
	}
	if byUser && slices.ContainsFunc(list, func(a *Agent) bool { return reportsToDispatcher(a.Snapshot().Meta.Parent) }) {
		what := "marked the goal done; its sessions were stopped"
		if !done {
			what = "reopened the goal"
		}
		h.mu.Lock()
		h.reports = append(h.reports, fmt.Sprintf("%s: the user %s.", name, what))
		h.mu.Unlock()
		h.flushReports()
	}
	return true
}

func (h *Hub) goalLeftovers(name string) []string {
	var out []string
	for _, a := range h.goalSessions(name) {
		m := a.Snapshot().Meta
		if m.Worktree == "" {
			continue
		}
		left, err := worktreeLeftovers(m)
		if err != nil {
			left = "changes Switchboard could not check"
		}
		if left != "" {
			out = append(out, fmt.Sprintf("%s's worktree at %s on branch %s has %s", m.Title, shortPathOn(m.Host, worktreeTop(m)), m.WorkBranch, left))
		}
	}
	return out
}

func (h *Hub) RemoveGoal(name string, keepWork bool, byUser bool) int {
	if name == "" {
		return 0
	}
	list := h.goalSessions(name)
	dispatched := slices.ContainsFunc(list, func(a *Agent) bool { return reportsToDispatcher(a.Snapshot().Meta.Parent) })
	gone := 0
	for _, a := range list {
		m := a.Snapshot().Meta
		drop := m.Worktree != ""
		if drop && keepWork {
			left, err := worktreeLeftovers(m)
			drop = err == nil && left == ""
		}
		if h.removeInBulk(a, drop) {
			gone++
		}
	}
	noneLeftReflecting := gone == len(list)
	if noneLeftReflecting {
		h.mu.Lock()
		delete(h.doneGoals, name)
		h.mu.Unlock()
	}
	h.save()
	h.each(func(v *View) { v.goalsChanged() })
	if gone == len(list) {
		h.scripts.event("goal-removed", nil, map[string]any{"goal": name, "by-user": byUser})
	}
	if byUser && dispatched {
		h.mu.Lock()
		h.reports = append(h.reports, fmt.Sprintf("%s: the user removed the goal and its sessions.", name))
		h.mu.Unlock()
		h.flushReports()
	}
	return gone
}

func (h *Hub) removeInBulk(a *Agent, dropWorktree bool) bool {
	a.skipIdleReflection()
	h.Remove(a, dropWorktree)
	return !slices.Contains(h.Agents(), a)
}

func (a *Agent) skipIdleReflection() {
	a.mu.Lock()
	if a.p == nil && a.refl == nil {
		a.Meta.Unreflected = false
	}
	a.mu.Unlock()
}

func leaveAfterReflecting(n int) string {
	switch {
	case n == 1:
		return "1 operator session leaves once it reflects."
	case n > 1:
		return fmt.Sprintf("%d operator sessions leave once they reflect.", n)
	}
	return ""
}

func (h *Hub) reopenGoal(name string) {
	if h.GoalDone(name) {
		h.SetGoalDone(name, false, false)
	}
}

func (h *Hub) Rename(a *Agent, title string) {
	a.mu.Lock()
	a.Meta.Title = title
	a.mu.Unlock()
	h.save()
	a.changed()
}

func (h *Hub) StopAll() {
	h.procMu.Lock()
	h.quitting.Store(true)
	h.procMu.Unlock()
	for _, a := range h.Agents() {
		a.mu.Lock()
		r := a.refl
		a.mu.Unlock()
		if r == nil {
			continue
		}
		r.mu.Lock()
		r.ending = true
		thens := r.thens
		r.thens = nil
		r.mu.Unlock()
		r.cancel()
		for _, then := range thens {
			then()
		}
	}
	kept := map[string]bool{}
	var remote []*proc
	all := append(h.Agents(), h.Dispatcher)
	for _, a := range all {
		a.mu.Lock()
		if a != h.Dispatcher && !a.stopAsked && a.refl == nil && h.keepsRunning(a.Meta) {
			kept[a.Meta.Host] = true
		} else if a.Meta.HostProc != "" {
			h.mu.Lock()
			h.cleanups = append(h.cleanups, pendingCleanup{Meta: a.Meta, Proc: a.Meta.HostProc})
			h.mu.Unlock()
			a.Meta.HostProc = ""
		}
		a.mu.Unlock()
	}
	h.save()
	h.mu.Lock()
	br := h.browser
	h.mu.Unlock()
	if br != nil {
		br.shutdown()
	}
	for _, a := range all {
		m := a.Snapshot().Meta
		if kept[m.Host] && m.HostProc != "" {
			continue
		}
		a.release()
		if p := a.proc(); p != nil && m.Host != "" {
			remote = append(remote, p)
		}
	}
	var kills sync.WaitGroup
	for _, p := range remote {
		select {
		case <-p.done:
		default:
			if p.hp != nil {
				kills.Go(p.hp.Kill)
			}
		}
	}
	h.procMu.Lock()
	list := slices.Collect(maps.Keys(h.procs))
	h.procMu.Unlock()
	sys.EndTrees(list, quitGrace)
	kills.Wait()
	h.detachKept(kept)
	h.mu.Lock()
	names := slices.Collect(maps.Keys(h.hostConfs))
	h.mu.Unlock()
	for _, name := range names {
		if c, ok := hosts.get(name).(host.Closer); ok {
			c.Close()
		}
	}
}

const quitGrace = 2 * time.Second

var errQuitting = errors.New("Switchboard is quitting")

func (h *Hub) start(cmd *exec.Cmd, low bool) error {
	h.procMu.Lock()
	defer h.procMu.Unlock()
	if h.quitting.Load() {
		return errQuitting
	}
	if err := sys.StartProcess(cmd, low); err != nil {
		return err
	}
	h.procs[cmd.Process] = struct{}{}
	return nil
}

func (h *Hub) reaped(p *os.Process) {
	h.procMu.Lock()
	delete(h.procs, p)
	h.procMu.Unlock()
}

func (h *Hub) takeInterrupted() []*Agent {
	h.mu.Lock()
	list := h.interrupted
	h.interrupted = nil
	h.mu.Unlock()
	var out []*Agent
	for _, a := range list {
		if a.Snapshot().State == Interrupted {
			out = append(out, a)
		}
	}
	return out
}

const resumeNote = "[switchboard] Switchboard restarted while you were in the middle of a turn, so that turn stopped. Check where things stand and carry on where you left off."

const resumeBackgroundNote = "[switchboard] Switchboard restarted while your background agents or commands were running, so they stopped and will not report back. Check where things stand and start again whatever still needs doing."

func (h *Hub) Resume(list []*Agent) {
	for _, a := range list {
		if s := a.Snapshot(); s.State == Interrupted && s.Meta.Last == "background" {
			go a.SendFrom(resumeBackgroundNote, "switchboard")
		} else if s.State == Interrupted {
			go a.SendFrom(resumeNote, "switchboard")
		}
	}
}

func (h *Hub) save() {
	if h.path == "" {
		return
	}
	h.saveMu.Lock()
	defer h.saveMu.Unlock()
	h.mu.Lock()
	s := saved{Settings: h.settings, UIStarts: h.uiStarts, ScriptStarts: h.scriptStarts, ScriptsOff: h.scriptsOff, BarDraft: savedDraft(h.barDraft), Cleanups: slices.Clone(h.cleanups), Limits: maps.Clone(h.limits)}
	agents := append([]*Agent(nil), h.agents...)
	archived := append([]*Agent(nil), h.archived...)
	done := maps.Clone(h.doneGoals)
	drafts := maps.Clone(h.drafts)
	h.mu.Unlock()
	keepDraft := func(a *Agent) {
		if t := savedDraft(drafts[a]); t != "" {
			if s.Drafts == nil {
				s.Drafts = map[string]string{}
			}
			s.Drafts[a.Meta.ID] = t
		}
	}
	for _, a := range agents {
		a.mu.Lock()
		s.Sessions = append(s.Sessions, a.savedMeta())
		keepDraft(a)
		if g := a.Meta.Goal; g != "" {
			if at, ok := done[g]; ok {
				s.DoneGoals = append(s.DoneGoals, g)
				if !at.IsZero() {
					if s.DoneAt == nil {
						s.DoneAt = map[string]time.Time{}
					}
					s.DoneAt[g] = at
				}
				delete(done, g)
			}
		}
		a.mu.Unlock()
	}
	for _, a := range archived {
		a.mu.Lock()
		s.Archived = append(s.Archived, a.savedMeta())
		a.mu.Unlock()
	}
	sort.Strings(s.DoneGoals)
	if d := h.Dispatcher; d != nil {
		d.mu.Lock()
		m := d.savedMeta()
		keepDraft(d)
		d.mu.Unlock()
		s.Dispatcher = &m
	}
	b, _ := json.MarshalIndent(s, "", "  ")
	_ = os.MkdirAll(filepath.Dir(h.path), 0o700)
	tmp := h.path + ".tmp"
	_ = os.Remove(tmp)
	if err := os.WriteFile(tmp, b, 0o600); err != nil {
		log.Printf("save: %v", err)
		return
	}
	_ = os.Rename(tmp, h.path)
}

func (h *Hub) attach(v *View) {
	h.mu.Lock()
	h.views[v] = struct{}{}
	h.mu.Unlock()
}

func (h *Hub) detach(v *View) {
	h.mu.Lock()
	delete(h.views, v)
	h.mu.Unlock()
}

func (h *Hub) each(fn func(*View)) {
	h.mu.Lock()
	vs := make([]*View, 0, len(h.views))
	for v := range h.views {
		vs = append(vs, v)
	}
	h.mu.Unlock()
	for _, v := range vs {
		fn(v)
	}
}

func (h *Hub) notify(a *Agent) {
	h.each(func(v *View) { v.agentChanged(a) })
	h.scripts.touch(a)
	if h.holding.Load() {
		go h.releaseHeld()
	}
}
func (h *Hub) alert(a *Agent) {
	h.each(func(v *View) { v.cue(a, cueNeedsYou) })
	h.notifyOS("need", a, "Needs you")
	h.report(a, "needs the user")
	h.scripts.event("needs-you", a, nil)
}

func (h *Hub) done(a *Agent) {
	if a.reflecting() {
		return
	}
	h.each(func(v *View) { v.cue(a, cueDone) })
	if a == h.Dispatcher {
		h.flushReports()
		h.placeDispatcher()
		return
	}
	h.refreshChanges(a)
	h.scripts.turnEnded(a)
	s := a.Snapshot()
	switch s.State {
	case Failed:
		h.notifyOS("fail", a, "Failed: "+oneLine(s.Err))
	case Done:
		h.notifyOS("done", a, "Done")
	}
	switch {
	case s.State == Failed:
		h.report(a, "failed: "+oneLine(s.Err))
		h.scripts.event("turn-end", a, map[string]any{"outcome": kwv("failed")})
	case len(s.Entries) > 0 && s.Entries[len(s.Entries)-1].Kind == EntryError:
		h.report(a, "stopped with an error: "+oneLine(s.Entries[len(s.Entries)-1].Text))
		h.scripts.event("turn-end", a, map[string]any{"outcome": kwv("error")})
	default:
		if !userTurn(s.Meta.TurnBy) {
			h.report(a, "finished its turn"+turnByReport[s.Meta.TurnBy])
		}
		h.scripts.event("turn-end", a, map[string]any{"outcome": kwv("done")})
	}
}

func (h *Hub) report(a *Agent, what string) {
	s := a.Snapshot()
	if !reportsToDispatcher(s.Meta.Parent) {
		return
	}
	line := fmt.Sprintf("%s (%s, %s) %s.", s.Meta.Title, providerOf(s.Meta), s.Meta.ID[:8], what)
	if s.Meta.Parent != "dispatcher" {
		line = fmt.Sprintf("%s (%s, %s, started by the user's script %s) %s.", s.Meta.Title, providerOf(s.Meta), s.Meta.ID[:8], strings.TrimPrefix(s.Meta.Parent, "script:"), what)
	}
	line, keep := h.scripts.reportLine(a, line)
	if !keep {
		return
	}
	if s.Meta.Goal != "" {
		line = s.Meta.Goal + ": " + line
	}
	h.mu.Lock()
	h.reports = append(h.reports, line)
	if h.reportTimer == nil {
		wait := max(reportWindow, time.Until(h.reportedAt.Add(reportGap)))
		h.reportTimer = time.AfterFunc(wait, func() {
			h.mu.Lock()
			h.reportTimer = nil
			h.mu.Unlock()
			h.flushReports()
		})
	}
	h.mu.Unlock()
}

// session reports wait a moment so a burst from a swarm reaches the dispatcher as one turn
var (
	reportWindow = 3 * time.Second
	reportGap    = 30 * time.Second
)

func (h *Hub) flushReports() {
	d := h.Dispatcher
	if st := d.Snapshot().State; st == Working || st == Starting || st == NeedsYou || st == Waiting {
		return
	}
	h.mu.Lock()
	rs := h.reports
	h.reports = nil
	if len(rs) > 0 {
		h.reportedAt = time.Now()
	}
	h.mu.Unlock()
	if len(rs) > 0 {
		go d.SendFrom("[switchboard]\n"+strings.Join(rs, "\n"), "switchboard")
	}
}
