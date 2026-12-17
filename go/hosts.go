package main

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"log"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"sort"
	"strings"
	"time"

	"switchboard/host"
	"switchboard/hostd"
)

type HostConfig struct {
	Name           string    `json:"name"`
	Kind           string    `json:"kind"`
	Target         string    `json:"target,omitempty"`
	Context        string    `json:"context,omitempty"`
	Container      string    `json:"container,omitempty"`
	User           string    `json:"user,omitempty"`
	Folder         string    `json:"folder,omitempty"`
	Preset         string    `json:"preset,omitempty"`
	Workspace      string    `json:"workspace,omitempty"`
	Wake           string    `json:"wake,omitempty"`
	Cap            int       `json:"cap,omitempty"`
	NormalPriority bool      `json:"normalPriority,omitempty"`
	Placeable      bool      `json:"placeable,omitempty"`
	StopOnQuit     bool      `json:"stopOnQuit,omitempty"`
	PlainSSH       bool      `json:"plainSSH,omitempty"`
	IdleMinutes    int       `json:"idleMinutes,omitempty"`
	QuietHours     int       `json:"quietHours,omitempty"`
	Repos          []RepoMap `json:"repos,omitempty"`
	Accounts       []Account `json:"accounts,omitempty"`
	Recent         []string  `json:"recent,omitempty"`
}

type RepoMap struct {
	Local  string `json:"local"`
	Remote string `json:"remote"`
}

type Account struct {
	Name string            `json:"name"`
	Env  map[string]string `json:"env"`
}

const defaultHostCap = 6

const defaultAccount = "default"

func (s Settings) host(name string) (HostConfig, bool) {
	i := slices.IndexFunc(s.Hosts, func(c HostConfig) bool { return c.Name == name })
	if i < 0 {
		return HostConfig{}, false
	}
	return s.Hosts[i], true
}

func (s Settings) hostCap(name string) int {
	if name == "" {
		return s.sessionCap()
	}
	c, ok := s.host(name)
	if !ok || c.Cap == 0 {
		return defaultHostCap
	}
	if c.Cap < 0 {
		return 0
	}
	return c.Cap
}

func (s Settings) lowOn(name string) bool {
	if name == "" {
		return true
	}
	c, _ := s.host(name)
	return !c.NormalPriority
}

func (s Settings) accounts(on string) []Account {
	if on == "" {
		return s.Accounts
	}
	c, _ := s.host(on)
	return c.Accounts
}

func (s Settings) account(on, name string) (Account, bool) {
	if name == "" {
		return Account{}, false
	}
	list := s.accounts(on)
	i := slices.IndexFunc(list, func(a Account) bool { return a.Name == name })
	if i < 0 {
		return Account{}, false
	}
	return list[i], true
}

func (s Settings) covers(on, name, provider string) bool {
	a, ok := s.account(on, name)
	return !ok || accountTouches(a, provider)
}

func (s Settings) coversKey(key string) bool {
	p, rest, ok := strings.Cut(key, "@")
	if !ok {
		return true
	}
	on, name, _ := strings.Cut(rest, "/")
	return s.covers(on, name, p)
}

func (s Settings) resolveAccount(on, name string) (string, bool) {
	if name == "" || strings.EqualFold(name, defaultAccount) {
		return "", true
	}
	_, ok := s.account(on, name)
	return name, ok
}

func (s Settings) accountEnv(on, name string) []string {
	a, ok := s.account(on, name)
	if !ok {
		return nil
	}
	keys := make([]string, 0, len(a.Env))
	for k := range a.Env {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	out := make([]string, 0, len(keys))
	for _, k := range keys {
		v := a.Env[k]
		if strings.HasPrefix(v, "~") {
			v = remoteHome(on, v)
		}
		out = append(out, k+"="+v)
	}
	return out
}

func (h *Hub) sessionEnv(m Meta) []string {
	return h.Settings().accountEnv(m.Host, m.Account)
}

func accountKey(m Meta) string {
	p := cmp.Or(m.Provider, "claude")
	if m.Host == "" && m.Account == "" {
		return p
	}
	return p + "@" + m.Host + "/" + m.Account
}

var envName = regexp.MustCompile(`^[A-Za-z_][A-Za-z0-9_]*$`)

var secretish = regexp.MustCompile(`(?i)^(sk-|ghp_|gho_|github_pat_|xox[bp]-|AKIA)|^[A-Za-z0-9+/_=-]{40,}$`)

func checkAccount(a Account) error {
	if strings.TrimSpace(a.Name) == "" {
		return errors.New("an account needs a name")
	}
	for k, v := range a.Env {
		if !envName.MatchString(k) {
			return fmt.Errorf("%q is not a variable name", k)
		}
		up := strings.ToUpper(k)
		if strings.Contains(up, "TOKEN") || strings.Contains(up, "KEY") || strings.Contains(up, "SECRET") || strings.Contains(up, "PASSWORD") {
			return fmt.Errorf("%s holds a secret; set it in the host's shell profile, not in Switchboard", k)
		}
		if secretish.MatchString(v) && !strings.HasPrefix(v, "/") && !strings.HasPrefix(v, "~") {
			return fmt.Errorf("the value of %s looks like a token; set secrets in the shell profile, not in Switchboard", k)
		}
	}
	return nil
}

func (h *Hub) hostFor(name string) host.Host {
	if name == "" {
		return h.local
	}
	return hosts.get(name)
}

func (h *Hub) binFor(on, name string) string {
	if on == "" {
		return h.bin(name)
	}
	if name == "claude" {
		if p, _ := whichOn(on, nil, name); strings.HasSuffix(p, "/.local/bin/claude") {
			return p
		}
	}
	return name
}

func (h *Hub) applyHosts() {
	h.applyMu.Lock()
	defer h.applyMu.Unlock()
	want := map[string]HostConfig{}
	for _, c := range h.Settings().Hosts {
		want[c.Name] = c
	}
	h.mu.Lock()
	have := h.hostConfs
	h.hostConfs = want
	h.mu.Unlock()
	for name := range have {
		if _, ok := want[name]; !ok {
			hosts.drop(name)
		}
	}
	for name, c := range want {
		if old, ok := have[name]; ok && sameConnection(c, old) {
			tuneHost(c)
			continue
		}
		hh, err := h.makeHost(c)
		if err != nil {
			log.Printf("host %s: %v", name, err)
			h.mu.Lock()
			delete(h.hostConfs, name)
			h.mu.Unlock()
			hosts.put(&failedHost{missingHost: missingHost{name: name}, why: host.Redact(err.Error()), retry: func() { go h.applyHosts() }})
			h.retryHostsSoon()
			continue
		}
		hosts.put(hh)
		if w, ok := hh.(host.Watcher); ok {
			w.OnState(func(st host.State) {
				if hosts.get(name) == hh {
					h.hostStateChanged(name, st)
				}
			})
		}
		if b, ok := hh.(interface{ Begin() }); ok {
			b.Begin()
		}
	}
}

func sameConnection(a, b HostConfig) bool {
	return a.Kind == b.Kind && a.Target == b.Target && a.Context == b.Context && a.Container == b.Container &&
		a.User == b.User && a.Folder == b.Folder && a.PlainSSH == b.PlainSSH &&
		a.Preset == b.Preset && a.Workspace == b.Workspace
}

func tuneHost(c HostConfig) {
	hh := hosts.get(c.Name)
	base := hh
	if x, ok := hh.(*hostd.Host); ok {
		x.SetIdleKill(c.quietLimit())
		base = x.Base
	}
	if s, ok := base.(*host.SSH); ok {
		s.SetWake(wakeCommand(c))
	}
}

func (h *Hub) makeHost(c HostConfig) (host.Host, error) {
	if c.Preset != "" {
		return h.makePresetHost(c)
	}
	switch c.Kind {
	case "ssh", "":
		if c.Target == "" {
			return nil, errors.New("no ssh target")
		}
		s := host.NewSSH(c.Name, c.Target, sshTestOpts())
		s.Wake = wakeCommand(c)
		return h.withHelper(s, c), nil
	case "docker", "devcontainer":
		return h.containerHost(c)
	}
	return nil, fmt.Errorf("unknown host kind %q", c.Kind)
}

func sshTestOpts() []string {
	if f := os.Getenv("SWITCHBOARD_SSH_CONFIG"); f != "" {
		return []string{"-F", f}
	}
	return nil
}

func wakeCommand(c HostConfig) string {
	if c.Wake != "" {
		return c.Wake
	}
	return presetWake(c)
}

func (h *Hub) hostStateChanged(name string, st host.State) {
	var working []string
	for _, a := range h.Agents() {
		a.mu.Lock()
		on := a.Meta.Host == name
		if on && (a.State == Working || a.State == NeedsYou || a.State == Starting) {
			working = append(working, a.Meta.Title)
		}
		a.mu.Unlock()
		if on {
			a.hostChanged(st)
		}
	}
	if st == host.Connected {
		h.flushHostQueue(name)
		h.reconnected(name)
	}
	h.mu.Lock()
	if h.hostDown == nil {
		h.hostDown = map[string]bool{}
	}
	wasDown := h.hostDown[name]
	news := st == host.Connected && wasDown || st == host.Unreachable && !wasDown
	if st != host.Connecting {
		h.hostDown[name] = st == host.Unreachable
	}
	h.mu.Unlock()
	if news && st == host.Connected {
		h.scripts.event("host-up", nil, map[string]any{"host": name})
	} else if news {
		h.scripts.event("host-down", nil, map[string]any{"host": name})
	}
	if len(working) > 0 && news {
		what := "went offline"
		if st == host.Connected {
			what = "is back"
		}
		h.mu.Lock()
		h.reports = append(h.reports, fmt.Sprintf("Host %s %s; its sessions: %s.", name, what, nameSome(working, 5)))
		h.mu.Unlock()
		h.flushReports()
	}
	h.each(func(v *View) { v.hostsChanged() })
}

var demoRun bool

func hostState(name string) host.State {
	if name == "" || demoRun {
		return host.Connected
	}
	return hosts.get(name).State()
}

var here = func() string {
	switch runtime.GOOS {
	case "darwin":
		return "this Mac"
	case "windows":
		return "this PC"
	}
	return "this computer"
}()

var hereTitle = "T" + here[1:]

func hostLabel(name string) string {
	if name == "" {
		return here
	}
	return name
}

func (s Settings) translateFolder(on, dir string) (string, bool) {
	c, ok := s.host(on)
	if !ok {
		return dir, false
	}
	clean := realPath(filepath.Clean(dir))
	for _, r := range c.Repos {
		if r.Local == "" || r.Remote == "" {
			continue
		}
		l := realPath(filepath.Clean(expandHome(r.Local)))
		if clean == l {
			return r.Remote, true
		}
		if rel, err := filepath.Rel(l, clean); err == nil && !strings.HasPrefix(rel, "..") {
			return r.Remote + "/" + filepath.ToSlash(rel), true
		}
	}
	return dir, false
}

func remoteHome(on, dir string) string {
	if on == "" {
		return expandHome(dir)
	}
	if !strings.HasPrefix(dir, "~") {
		return dir
	}
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	info, err := hosts.get(on).Info(ctx)
	if err != nil {
		return dir
	}
	return host.ExpandHome(info, dir)
}

func (a *Agent) hostChanged(st host.State) {
	a.changed()
}

func (h *Hub) reconnected(name string) {
	if h.dispatcherHost() == name {
		go h.checkDispatcher()
		go h.Dispatcher.flushQueued()
	}
	for _, a := range h.Agents() {
		if a.Snapshot().Meta.Host == name {
			go a.refreshBranch()
			go a.flushQueued()
			h.refreshChanges(a)
		}
	}
	go h.loadHostModels(name)
	go h.readCodexLimits(name)
	go h.readClaudeLimits(name)
	if list := h.takeDropped(name); len(list) > 0 {
		if v := h.anyView(); v != nil {
			v.s.Update(func() { v.confirmReconnect(name, list) })
		}
	}
}

func (h *Hub) lateHistory(a *Agent) {
	if _, ok := a.drv.(claudeDriver); !ok {
		return
	}
	b, err := claudeTranscript(h, a.Snapshot().Meta)
	if err != nil {
		log.Printf("history of %s: %v", a.Snapshot().Meta.Title, err)
		return
	}
	a.event(func() bool {
		if len(a.Entries) > 0 {
			return false
		}
		st, act := a.State, a.Activity
		claudeReplay(a, b)
		a.State, a.Activity = st, act
		return true
	})
}

const dropNote = "[switchboard] The connection to the machine you run on dropped in the middle of your turn, so that turn stopped. Check where things stand and carry on where you left off."

func (h *Hub) noteInterrupted(a *Agent) {
	on := a.Meta.Host
	h.mu.Lock()
	if h.dropped == nil {
		h.dropped = map[string][]*Agent{}
	}
	if !slices.Contains(h.dropped[on], a) {
		h.dropped[on] = append(h.dropped[on], a)
	}
	h.mu.Unlock()
}

func (h *Hub) takeDropped(on string) []*Agent {
	h.mu.Lock()
	list := h.dropped[on]
	delete(h.dropped, on)
	h.mu.Unlock()
	var out []*Agent
	for _, a := range list {
		if a.Snapshot().State == Interrupted {
			out = append(out, a)
		}
	}
	return out
}

const dropBackgroundNote = "[switchboard] The connection to the machine you run on dropped while your background agents or commands were running, so they stopped and will not report back. Check where things stand and start again whatever still needs doing."

func (h *Hub) ResumeDropped(list []*Agent) {
	for _, a := range list {
		switch s := a.Snapshot(); {
		case s.State == Interrupted && s.Meta.Last == "background":
			go a.SendFrom(dropBackgroundNote, "switchboard")
		case s.State == Interrupted:
			go a.SendFrom(dropNote, "switchboard")
		}
	}
}

func (h *Hub) hostRows() []map[string]any {
	set := h.Settings()
	running := map[string]int{}
	for _, a := range h.Agents() {
		if a != h.Dispatcher && a.holdsSlot() {
			running[a.Snapshot().Meta.Host]++
		}
	}
	limits, now := h.Limits(), time.Now()
	accountRows := func(on string, list []Account, agents []string) []map[string]any {
		var out []map[string]any
		for _, name := range append([]string{""}, accountNamesOf(list)...) {
			usage := map[string]any{}
			for _, p := range providers {
				if !set.covers(on, name, p) {
					continue
				}
				key := accountKey(Meta{Provider: p, Host: on, Account: name})
				l, ok := limits[key]
				why := h.usageWhy(key)
				if !ok && why == "" && agents != nil && !slices.Contains(agents, p) {
					why = providerName(p) + " is not installed on " + hostLabel(on)
				}
				usage[p] = limitRow(l, ok, why, now)
			}
			login := loginRow(h.loginOf(accountKey(Meta{Provider: "claude", Host: on, Account: name})))
			out = append(out, map[string]any{"name": cmp.Or(name, defaultAccount), "usage": usage, "claude_login": login})
		}
		return out
	}
	agentsOn := func(on string) []string {
		out := []string{}
		for _, p := range providers {
			if on == "" {
				if checkBin(h, p) == nil {
					out = append(out, p)
				}
				continue
			}
			if path, err := whichOn(on, nil, p); err == nil && path != "" {
				out = append(out, p)
			}
		}
		return out
	}
	loadOf := func(on string) string {
		s, err := h.loadOf(on)
		if err != nil {
			return ""
		}
		return s.String()
	}
	agentsHere := agentsOn("")
	rows := []map[string]any{{
		"name": hostLabel(""), "kind": here, "state": "connected", "running": running[""], "cap": set.hostCap(""),
		"load": loadOf(""), "agents": agentsHere, "accounts": accountRows("", set.Accounts, agentsHere), "placeable": true,
	}}
	for _, c := range set.Hosts {
		st := hostState(c.Name)
		var agents []string
		if st == host.Connected {
			agents = agentsOn(c.Name)
		}
		row := map[string]any{"name": c.Name, "kind": cmp.Or(c.Kind, "ssh"), "state": st.String(),
			"running": running[c.Name], "cap": set.hostCap(c.Name), "accounts": accountRows(c.Name, c.Accounts, agents), "placeable": c.Placeable}
		if len(c.Repos) > 0 {
			row["repos"] = c.Repos
		}
		if st == host.Connected {
			row["load"] = loadOf(c.Name)
			row["agents"] = agents
		} else if e, ok := hosts.get(c.Name).(interface{ LastError() string }); ok && e.LastError() != "" {
			row["why"] = e.LastError()
		}
		rows = append(rows, row)
	}
	return rows
}

func shortPathOn(on, p string) string {
	if on == "" {
		return shortPath(p)
	}
	if hh := hosts.get(on); hh.State() == host.Connected {
		ctx, cancel := context.WithTimeout(context.Background(), time.Second)
		info, err := hh.Info(ctx)
		cancel()
		if err == nil && info.Home != "" && (p == info.Home || strings.HasPrefix(p, info.Home+"/")) {
			p = "~" + p[len(info.Home):]
		}
	}
	parts := strings.Split(p, "/")
	if len(parts) > 4 {
		p = "…/" + strings.Join(parts[len(parts)-3:], "/")
	}
	return p
}

func (h *Hub) anyView() *View {
	h.mu.Lock()
	defer h.mu.Unlock()
	for v := range h.views {
		return v
	}
	return nil
}

type failedHost struct {
	missingHost
	why   string
	retry func()
}

func (f *failedHost) LastError() string { return "could not set up: " + f.why }
func (f *failedHost) Reconnect()        { f.retry() }

func (h *Hub) retryHostsSoon() {
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.hostRetry != nil {
		return
	}
	h.hostRetry = time.AfterFunc(time.Minute, func() {
		h.mu.Lock()
		h.hostRetry = nil
		h.mu.Unlock()
		h.applyHosts()
	})
}
