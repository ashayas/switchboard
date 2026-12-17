package main

import (
	"context"
	"slices"
	"strings"

	"switchboard/host"
	"switchboard/sys"
	"testing"
	"time"
)

func TestTheHostsScreensShowAHostItsSessionsAndItsActions(t *testing.T) {
	r := newOpenRig(t, 0, 0)
	r.v.hub.UpdateSettings(func(s *Settings) {
		s.Hosts = []HostConfig{{Name: "buildbox", Kind: "ssh", Target: "me@buildbox", Repos: []RepoMap{{Local: "~/code/app", Remote: "/srv/app"}},
			Accounts: []Account{{Name: "work", Env: map[string]string{"CLAUDE_CONFIG_DIR": "/home/me/.claude-work"}}}}}
		s.SettingsTab = "Hosts"
	})
	r.do(r.v.openSettings)
	texts := strings.Join(nodeTexts(r.v.settings.paneBox), "\n")
	for _, want := range []string{"buildbox", "ssh me@buildbox, with the helper", "Add host", "Cloud hand off"} {
		if !strings.Contains(texts, want) {
			t.Errorf("Hosts tab lacks %q", want)
		}
	}
	if slices.Contains(nodeTexts(r.v.settings.paneBox), "Save") {
		t.Error("the Hosts tab has a Save button, though its settings save as they change")
	}
	r.do(func() { r.v.editHost(r.v.hub.Settings().Hosts[0], false) })
	r.do(r.v.openNew)
	names, labels := r.v.hub.newSessionHosts()
	if !slices.Equal(names, []string{"", "buildbox", cloudHost}) || !strings.HasPrefix(labels[1], "buildbox (") {
		t.Fatalf("New session hosts %q %q", names, labels)
	}
	if got := r.v.hub.recentFoldersOn("buildbox"); !slices.Contains(got, "/srv/app") {
		t.Fatalf("folders on buildbox %q", got)
	}
	r.do(r.v.closeDialog)
	a := wallSession(t, r.v.hub, Meta{Title: "far", Cwd: t.TempDir(), Host: "buildbox"})
	var items []string
	r.do(func() {
		for _, it := range append(r.v.hostItems(a, "On far"), r.v.paletteItems()...) {
			items = append(items, it.label)
		}
	})
	for _, want := range []string{"Fetch its branch to " + here, "Copy the shell command for its folder", "Reconnect buildbox"} {
		if !slices.Contains(items, want) {
			t.Errorf("palette lacks %q", want)
		}
	}
	if text, color := statusLine(a.Snapshot()); !strings.HasPrefix(text, "Offline: buildbox") || color != "$stFail" {
		t.Errorf("offline status %q %s", text, color)
	}
}

type slowHost struct{ switchHost }

func (s *slowHost) Run(ctx context.Context, c host.Cmd) (host.Result, error) {
	time.Sleep(2 * time.Second)
	return host.Result{Code: 1}, nil
}

func TestCheckingARemoteFolderNeverBlocksTheWindow(t *testing.T) {
	r := newOpenRig(t, 0, 0)
	sh := &slowHost{switchHost{name: "slow", st: host.Connected}}
	hosts.put(sh)
	t.Cleanup(func() { hosts.drop("slow") })
	var c busyCheck
	got := make(chan bool, 1)
	start := time.Now()
	r.do(func() { r.v.checkBusy(&c, "slow", "/srv/app", func(b bool) { got <- b }) })
	if d := time.Since(start); d > 500*time.Millisecond {
		t.Fatalf("the check held the window for %s", d)
	}
	select {
	case <-got:
	case <-time.After(10 * time.Second):
		t.Fatal("the answer never came")
	}
}

func TestAHostWithSessionsCannotBeRenamed(t *testing.T) {
	h := newHub(nil, "")
	c := HostConfig{Name: "box", Kind: "ssh", Target: "x"}
	h.UpdateSettings(func(s *Settings) { s.Hosts = []HostConfig{c} })
	renamed := c
	renamed.Name = "crate"
	if err := h.checkHostConfig(renamed, "box", false); err != nil {
		t.Fatalf("a host with no sessions: %v", err)
	}
	wallSession(t, h, Meta{Title: "far", Cwd: "/srv", Host: "box"})
	if err := h.checkHostConfig(renamed, "box", false); err == nil {
		t.Fatal("renamed a host its sessions name")
	}
}

func TestAHostWithHelperSessionsCannotSwitchToPlainSSH(t *testing.T) {
	h := newHub(nil, "")
	c := HostConfig{Name: "box", Kind: "ssh", Target: "x"}
	h.UpdateSettings(func(s *Settings) { s.Hosts = []HostConfig{c} })
	plain := c
	plain.PlainSSH = true
	if err := h.checkHostConfig(plain, "box", false); err != nil {
		t.Fatalf("a host with no sessions: %v", err)
	}
	wallSession(t, h, Meta{Title: "far", Cwd: "/srv", Host: "box", HostProc: "b1:p1"})
	if err := h.checkHostConfig(plain, "box", false); err == nil {
		t.Fatal("switched a host with helper sessions to plain ssh")
	}
	if err := h.checkHostConfig(c, "box", false); err != nil {
		t.Fatalf("an edit that keeps the helper: %v", err)
	}
}

func TestAHostThatFailsToSetUpSaysWhyAndIsTriedAgain(t *testing.T) {
	h := newHub(nil, "")
	h.UpdateSettings(func(s *Settings) { s.Hosts = []HostConfig{{Name: "broken", Kind: "nonsense"}} })
	h.applyHosts()
	t.Cleanup(func() { hosts.drop("broken") })
	e, ok := hosts.get("broken").(interface {
		LastError() string
		Reconnect()
	})
	if !ok || !strings.Contains(e.LastError(), "nonsense") {
		t.Fatalf("host %T", hosts.get("broken"))
	}
	h.mu.Lock()
	_, kept := h.hostConfs["broken"]
	h.mu.Unlock()
	if kept {
		t.Fatal("a host that failed is recorded as set up, so it is never tried again")
	}
}

func TestTheDispatcherAsksBeforePlacingASessionOnAHostNotMarkedPlaceable(t *testing.T) {
	h := newHub(nil, "")
	h.UpdateSettings(func(s *Settings) {
		s.Hosts = []HostConfig{{Name: "box", Kind: "ssh", Target: "x"}, {Name: "open", Kind: "ssh", Target: "y", Placeable: true}}
	})
	placing := func(why []string) bool {
		return slices.ContainsFunc(why, func(w string) bool { return strings.Contains(w, "may place sessions") })
	}
	if !placing(h.startReasons("box", "/srv/app", "default", "")) {
		t.Fatal("no approval asked for a host not marked placeable")
	}
	if placing(h.startReasons("open", "/srv/app", "default", "")) {
		t.Fatal("approval asked for a placeable host")
	}
}

func TestThisMacsRecentFoldersLeaveOutHostSessions(t *testing.T) {
	h := newHub(nil, "")
	wallSession(t, h, Meta{Title: "far", Cwd: "/home/u/proj", Host: "box"})
	wallSession(t, h, Meta{Title: "near", Cwd: "/Users/u/app"})
	if got := h.recentFolders(""); slices.Contains(got, "/home/u/proj") || !slices.Contains(got, "/Users/u/app") {
		t.Fatalf("this Mac's recent folders: %v", got)
	}
}

func TestAHostThatKeepsFailingToReconnectIsReportedOfflineOnce(t *testing.T) {
	h := newHub(nil, "")
	h.Dispatcher.mu.Lock()
	h.Dispatcher.State = Working
	h.Dispatcher.mu.Unlock()
	a := wallSession(t, h, Meta{Title: "far", Cwd: "/srv", Host: "flap"})
	a.mu.Lock()
	a.State = Working
	a.mu.Unlock()
	h.hostStateChanged("flap", host.Connected)
	for range 3 {
		h.hostStateChanged("flap", host.Unreachable)
		h.hostStateChanged("flap", host.Connecting)
	}
	h.hostStateChanged("flap", host.Unreachable)
	h.mu.Lock()
	n := 0
	for _, r := range h.reports {
		if strings.Contains(r, "went offline") {
			n++
		}
	}
	h.mu.Unlock()
	if n != 1 {
		t.Fatalf("%d offline reports for one outage", n)
	}
}

func TestTheHostTestWarnsWhenLogoutWouldEndTheHelper(t *testing.T) {
	if _, bad := logoutRow("b true|no"); !bad {
		t.Fatal("no warning when logind kills at logout and the user does not linger")
	}
	for _, out := range []string{"b true|yes", "b false|no", "|"} {
		if _, bad := logoutRow(out); bad {
			t.Fatalf("a warning for %q", out)
		}
	}
}

func TestAHostCannotBeRemovedOrRepointedWhileItsSessionsWork(t *testing.T) {
	sh := &switchHost{name: "busybox", st: host.Connected}
	hosts.put(sh)
	t.Cleanup(func() { hosts.drop("busybox") })
	h := newHub(nil, "")
	c := HostConfig{Name: "busybox", Kind: "ssh", Target: "x"}
	h.UpdateSettings(func(s *Settings) { s.Hosts = []HostConfig{c} })
	a := wallSession(t, h, Meta{Title: "far", Cwd: "/srv", Host: "busybox", HostProc: "b:p1"})
	a.mu.Lock()
	a.State = Working
	a.mu.Unlock()
	if h.removeHostCheck("busybox") == nil {
		t.Fatal("removed a connected host while a session works on it")
	}
	moved := c
	moved.Target = "elsewhere"
	if h.checkHostConfig(moved, "busybox", false) == nil {
		t.Fatal("repointed a connected host while a session works on it")
	}
	tuned := c
	tuned.Wake = "true"
	if err := h.checkHostConfig(tuned, "busybox", false); err != nil {
		t.Fatalf("a change that keeps the connection: %v", err)
	}
	a.mu.Lock()
	a.State = Done
	a.mu.Unlock()
	if err := h.removeHostCheck("busybox"); err != nil {
		t.Fatalf("an idle session blocked the removal: %v", err)
	}
}

func TestRemovingAHostChecksAgainWhenItIsDone(t *testing.T) {
	sh := &switchHost{name: "laterbusy", st: host.Connected}
	hosts.put(sh)
	t.Cleanup(func() { hosts.drop("laterbusy") })
	h := newHub(nil, "")
	h.UpdateSettings(func(s *Settings) { s.Hosts = []HostConfig{{Name: "laterbusy", Kind: "ssh", Target: "x"}} })
	a := wallSession(t, h, Meta{Title: "far", Cwd: "/srv", Host: "laterbusy", HostProc: "b:p1"})
	a.mu.Lock()
	a.State = Working
	a.mu.Unlock()
	if err := h.removeHost("laterbusy"); err == nil {
		t.Fatal("the host was removed while a session worked on it")
	}
	if _, ok := h.Settings().host("laterbusy"); !ok {
		t.Fatal("the host is gone")
	}
}

type loadHost struct {
	host.Local
	name string
	load sys.Load
}

func (l *loadHost) Name() string                           { return l.name }
func (l *loadHost) IsLocal() bool                          { return false }
func (l *loadHost) State() host.State                      { return host.Connected }
func (l *loadHost) Load(context.Context) (sys.Load, error) { return l.load, nil }

func TestALimitedSessionResumesByItsOwnHostsLoad(t *testing.T) {
	hosts.put(&loadHost{name: "calmbox", load: sys.Load{Cores: 8, Load1: 0.5, MemFree: 60}})
	hosts.put(&loadHost{name: "hotbox", load: sys.Load{Cores: 1, Load1: 9, MemFree: 60}})
	t.Cleanup(func() { hosts.drop("calmbox"); hosts.drop("hotbox") })
	h := newHub(nil, "")
	past := time.Now().Add(-time.Minute)
	calm := wallSession(t, h, Meta{Title: "calm", Cwd: "/srv", Host: "calmbox", ResumeAt: past})
	hot := wallSession(t, h, Meta{Title: "hot", Cwd: "/srv", Host: "hotbox", ResumeAt: past})
	for _, a := range []*Agent{calm, hot} {
		a.mu.Lock()
		a.State = Waiting
		a.mu.Unlock()
	}
	got := h.resumeDue(time.Now())
	if len(got) != 1 || got[0] != calm {
		var names []string
		for _, a := range got {
			names = append(names, a.Snapshot().Meta.Title)
		}
		t.Fatalf("resumed %v, want only the session on the calm host", names)
	}
}

func TestAStopWaitingForAHostKeepsItFromSwitchingToPlainSSH(t *testing.T) {
	h := newHub(nil, "")
	c := HostConfig{Name: "away2", Kind: "ssh", Target: "x"}
	h.UpdateSettings(func(s *Settings) { s.Hosts = []HostConfig{c} })
	h.queueCleanupLoaded(pendingCleanup{Meta: Meta{ID: "s1", Host: "away2"}, Proc: "b:p1"})
	plain := c
	plain.PlainSSH = true
	if h.checkHostConfig(plain, "away2", false) == nil {
		t.Fatal("switched to plain ssh while a stop waits to reach the helper")
	}
}

func TestAStopForAHostThatNoLongerRunsItsHelperIsKept(t *testing.T) {
	sh := &switchHost{name: "plainnow", st: host.Connected}
	hosts.put(sh)
	t.Cleanup(func() { hosts.drop("plainnow") })
	h := newHub(nil, "")
	h.queueCleanupLoaded(pendingCleanup{Meta: Meta{ID: "s1", Host: "plainnow"}, Proc: "b:p1", Remove: true, Worktree: true})
	time.Sleep(300 * time.Millisecond)
	h.mu.Lock()
	n := len(h.cleanups)
	h.mu.Unlock()
	if n != 1 {
		t.Fatal("a stop that never reached its process was taken as done")
	}
}
