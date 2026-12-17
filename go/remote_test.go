package main

import (
	"bytes"
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"
	"time"

	"switchboard/host"
	"switchboard/hostd"
)

func remoteHub(t *testing.T, helper bool) (*Hub, string) {
	h, repoDir, _ := remoteHubAt(t, helper, "")
	return h, repoDir
}

func remoteHubAt(t *testing.T, helper bool, state string) (*Hub, string, HostConfig) {
	spec := os.Getenv("SWITCHBOARD_TEST_SSH")
	if spec == "" {
		t.Skip("SWITCHBOARD_TEST_SSH is not set")
	}
	f := strings.Fields(spec)
	target := f[len(f)-1]
	if i := slices.Index(f, "-F"); i >= 0 {
		t.Setenv("SWITCHBOARD_SSH_CONFIG", f[i+1])
	}
	probe := host.NewSSH("probe", target, sshTestOpts())
	ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
	defer cancel()
	if err := probe.Connect(ctx); err != nil {
		t.Fatal(err)
	}
	defer probe.Close()
	info, err := probe.Info(ctx)
	if err != nil {
		t.Fatal(err)
	}
	bin := filepath.Join(t.TempDir(), "fakeagent")
	build := exec.Command("go", "build", "-o", bin, "./testdata/fakeagent")
	build.Env = append(os.Environ(), "CGO_ENABLED=0", "GOOS="+info.OS, "GOARCH="+info.Arch)
	if out, err := build.CombinedOutput(); err != nil {
		t.Fatalf("build the fake agent: %v\n%s", err, out)
	}
	data, _ := os.ReadFile(bin)
	fake := info.Home + "/sbfake-" + newID()[:8]
	if err := probe.MkdirAll(ctx, fake, 0o755); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"claude", "codex"} {
		if err := probe.WriteFile(ctx, fake+"/"+name, data, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	repoDir := info.Temp + "/sbrepo-" + newID()[:8]
	if _, err := host.Output(ctx, probe, host.Cmd{Argv: []string{"sh", "-c", `mkdir -p "$1" && cd "$1" && git init -q -b main && git config user.email t@t && git config user.name t && echo one > a.txt && git add . && git commit -qm init`, "sh", repoDir}}); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
		defer cancel()
		p := host.NewSSH("probe", target, sshTestOpts())
		if p.Connect(ctx) == nil {
			_ = p.RemoveAll(ctx, repoDir)
			_ = p.RemoveAll(ctx, info.Data+"/switchboard/worktrees")
			p.Close()
		}
	})
	h := newHub(map[string]string{}, state)
	if err := h.startMCP(); err != nil {
		t.Fatal(err)
	}
	c := HostConfig{Name: "vm", Kind: "ssh", Target: target, PlainSSH: !helper,
		Accounts: []Account{{Name: "fake", Env: map[string]string{"PATH": fake + ":/usr/local/bin:/usr/bin:/bin"}}}}
	if helper {
		dir := t.TempDir()
		hb := exec.Command("go", "build", "-trimpath", "-ldflags", "-s -w", "-o", filepath.Join(dir, helperName(info.OS, info.Arch)), "./cmd/switchboard-hostd")
		hb.Env = append(os.Environ(), "CGO_ENABLED=0", "GOOS="+info.OS, "GOARCH="+info.Arch)
		if out, err := hb.CombinedOutput(); err != nil {
			t.Fatalf("build the helper: %v\n%s", err, out)
		}
		t.Setenv("SWITCHBOARD_HOSTD_DIR", dir)
	}
	h.UpdateSettings(func(s *Settings) { s.Hosts = []HostConfig{c} })
	h.applyHosts()
	t.Cleanup(func() {
		noteBuild()
		h.StopAll()
		relaunchDrop("vm")
		p := host.NewSSH("probe", target, sshTestOpts())
		ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
		defer cancel()
		if p.Connect(ctx) == nil {
			endLeftovers(ctx, p, fake)
			p.Close()
		}
	})
	waitHost(t)
	return h, repoDir, c
}

var testBuilds []string

func noteBuild() {
	if hh, ok := hosts.get("vm").(*hostd.Host); ok && hh.DaemonBuild() != "" {
		testBuilds = append(testBuilds, hh.DaemonBuild())
	}
}

func endLeftovers(ctx context.Context, h host.Host, fakeDir string) {
	end := `M=$1; export M; ps -eo pid,args | awk -v me=$$ 'index($0, ENVIRON["M"]) && $1 != me {print $1}' | xargs kill -KILL 2>/dev/null; true`
	marks := []string{fakeDir + "/"}
	for _, b := range testBuilds {
		marks = append(marks, "/hostd/"+b+"/")
	}
	builds := testBuilds
	testBuilds = nil
	gone := []string{"rm", "-rf", fakeDir}
	if info, err := h.Info(ctx); err == nil {
		for _, b := range builds {
			gone = append(gone, info.Data+"/switchboard/hostd/"+b)
		}
	}
	defer host.Output(ctx, h, host.Cmd{Argv: gone})
	for _, m := range marks {
		_, _ = host.Output(ctx, h, host.Cmd{Argv: []string{"sh", "-c", end, "sh", m}})
	}
}

func waitHost(t *testing.T) {
	t.Helper()
	deadline := time.Now().Add(time.Minute)
	for hostState("vm") != host.Connected {
		if time.Now().After(deadline) {
			t.Fatalf("vm did not connect: %v", hosts.get("vm"))
		}
		time.Sleep(50 * time.Millisecond)
	}
	noteBuild()
}

func lastAssistant(s Snapshot) string {
	for i := len(s.Entries) - 1; i >= 0; i-- {
		if s.Entries[i].Kind == EntryAssistant {
			return s.Entries[i].Text
		}
	}
	return ""
}

func runRemoteTurn(t *testing.T, h *Hub, a *Agent) Snapshot {
	t.Helper()
	go a.Send("make the edit")
	s := waitForLong(t, a, "the permission prompt from the host", func(s Snapshot) bool { return s.State == NeedsYou && len(s.Pending) == 1 })
	a.Answer(s.Pending[0].ReqID, true, false, nil)
	return waitForLong(t, a, "the turn to end", func(s Snapshot) bool { return s.State == Done && strings.HasPrefix(lastAssistant(s), "decision") })
}

func waitForLong(t *testing.T, a *Agent, what string, ok func(Snapshot) bool) Snapshot {
	t.Helper()
	deadline := time.Now().Add(60 * time.Second)
	for time.Now().Before(deadline) {
		if s := a.Snapshot(); ok(s) {
			return s
		}
		time.Sleep(20 * time.Millisecond)
	}
	s := a.Snapshot()
	t.Fatalf("%s: state %s, err %q, entries %+v", what, s.State, s.Err, s.Entries)
	return s
}

func bothWays(t *testing.T, fn func(t *testing.T, helper bool)) {
	t.Run("plain", func(t *testing.T) { fn(t, false) })
	t.Run("helper", func(t *testing.T) { fn(t, true) })
}

func TestAClaudeSessionOnAnSSHHostRunsAsksAndReportsItsChanges(t *testing.T) {
	bothWays(t, claudeOnHost)
	t.Run("helper without connection sharing", func(t *testing.T) {
		host.DirectDefault = true
		t.Cleanup(func() { host.DirectDefault = runtime.GOOS == "windows" })
		claudeOnHost(t, true)
	})
}

func claudeOnHost(t *testing.T, helper bool) {
	h, repoDir := remoteHub(t, helper)
	a, err := h.New(Meta{Title: "far", Cwd: repoDir, Host: "vm", Account: "fake", Mode: "default"}, false)
	if err != nil {
		t.Fatal(err)
	}
	s := runRemoteTurn(t, h, a)
	if got := lastAssistant(s); !strings.Contains(got, "decision allow") || !strings.Contains(got, "tool server ok") {
		t.Fatalf("reply %q", got)
	}
	if s.Meta.Repo != repoDir || len(s.Meta.Checkpoints) == 0 || s.Meta.Checkpoints[0] == "" {
		t.Fatalf("repo %q checkpoints %v", s.Meta.Repo, s.Meta.Checkpoints)
	}
	c := computeChanges("vm", repoDir, s.Meta.Checkpoints, changeLimits)
	if c.err != "" || len(c.files) != 1 || c.files[0].path != "remote-edit.txt" {
		t.Fatalf("changes %+v", c)
	}
	w := workOf(a.Snapshot(), nil)
	if w.Err != "" || len(w.Files) != 1 || w.Files[0].Status != "uncommitted" {
		t.Fatalf("work %+v", w)
	}
	if cmds := h.commands("vm", "fake", "claude", repoDir); len(cmds) == 0 || cmds[0].Name != "remote-only" {
		t.Fatalf("slash commands from the host's account: %+v", cmds)
	}
	a.Stop()
	waitForLong(t, a, "the session to end", func(s Snapshot) bool { return s.State == Ended })
}

func TestASecondSessionInARemoteRepoGetsAWorktreeOnTheHost(t *testing.T) {
	bothWays(t, worktreeOnHost)
}

func worktreeOnHost(t *testing.T, helper bool) {
	h, repoDir := remoteHub(t, helper)
	first, err := h.New(Meta{Title: "one", Cwd: repoDir, Host: "vm", Account: "fake"}, false)
	if err != nil {
		t.Fatal(err)
	}
	if !h.RepoBusy("vm", repoDir) || h.RepoBusy("", repoDir) {
		t.Fatal("repo busy is not per host")
	}
	second, err := h.New(Meta{Title: "two", Cwd: repoDir, Host: "vm", Account: "fake"}, true)
	if err != nil {
		t.Fatal(err)
	}
	m := second.Snapshot().Meta
	if m.Worktree == "" || !strings.Contains(m.Worktree, "/switchboard/worktrees/") || m.WorkBranch == "" {
		t.Fatalf("worktree %+v", m)
	}
	runRemoteTurn(t, h, second)
	if left, err := worktreeLeftovers(m); err != nil || !strings.Contains(left, "uncommitted") {
		t.Fatalf("leftovers %q %v", left, err)
	}
	h.Remove(second, true)
	h.Remove(first, false)
	ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
	defer cancel()
	if _, err := hosts.get("vm").Stat(ctx, m.Worktree); err == nil {
		t.Fatal("worktree was not removed")
	}
}

func TestACodexSessionOnAnSSHHostReachesTheToolServer(t *testing.T) {
	bothWays(t, codexOnHost)
}

func codexOnHost(t *testing.T, helper bool) {
	h, repoDir := remoteHub(t, helper)
	a, err := h.New(Meta{Title: "codex far", Provider: "codex", Cwd: repoDir, Host: "vm", Account: "fake", Mode: "default"}, false)
	if err != nil {
		t.Fatal(err)
	}
	s := runRemoteTurn(t, h, a)
	if got := lastAssistant(s); !strings.Contains(got, "tool server ok") {
		t.Fatalf("reply %q", got)
	}
	a.Stop()
}

func TestAPromptOnAHelperHostSurvivesADroppedConnection(t *testing.T) {
	h, repoDir := remoteHub(t, true)
	a, err := h.New(Meta{Title: "sturdy", Cwd: repoDir, Host: "vm", Account: "fake", Mode: "default"}, false)
	if err != nil {
		t.Fatal(err)
	}
	go a.Send("make the edit")
	s := waitForLong(t, a, "the prompt", func(s Snapshot) bool { return s.State == NeedsYou && len(s.Pending) == 1 })
	hh := hosts.get("vm").(*hostd.Host)
	hh.Base.(*host.SSH).Drop()
	deadline := time.Now().Add(30 * time.Second)
	for hostState("vm") == host.Connected && time.Now().Before(deadline) {
		time.Sleep(10 * time.Millisecond)
	}
	if st := a.Snapshot(); st.State != NeedsYou || len(st.Pending) != 1 {
		t.Fatalf("after the drop: %s %d pending", st.State, len(st.Pending))
	}
	a.Answer(s.Pending[0].ReqID, true, false, nil)
	got := waitForLong(t, a, "the turn to end after reconnect", func(s Snapshot) bool { return s.State == Done && strings.HasPrefix(lastAssistant(s), "decision") })
	if !strings.Contains(lastAssistant(got), "decision allow") {
		t.Fatalf("reply %q", lastAssistant(got))
	}
}

func TestAHelperSessionKeepsRunningThroughAQuitAndTheNextLaunchAdoptsIt(t *testing.T) {
	for _, provider := range []string{"", "codex"} {
		t.Run(cmpOr(provider, "claude"), func(t *testing.T) { quitAndAdopt(t, provider) })
	}
}

func quitAndAdopt(t *testing.T, provider string) {
	state := filepath.Join(settledDir(t), "state.json")
	h, repoDir, _ := remoteHubAt(t, true, state)
	a, err := h.New(Meta{Title: "kept", Provider: provider, Cwd: repoDir, Host: "vm", Account: "fake", Mode: "default"}, false)
	if err != nil {
		t.Fatal(err)
	}
	go a.Send("make the edit")
	waitForLong(t, a, "the prompt", func(s Snapshot) bool { return s.State == NeedsYou && len(s.Pending) == 1 })
	id := a.Snapshot().Meta.ID
	h.StopAll()
	relaunchDrop("vm")

	h2 := newHub(map[string]string{}, state)
	if err := h2.startMCP(); err != nil {
		t.Fatal(err)
	}
	h2.applyHosts()
	t.Cleanup(func() { h2.StopAll() })
	b := h2.Agents()[slices.IndexFunc(h2.Agents(), func(x *Agent) bool { return x.Snapshot().Meta.ID == id })]
	waitHost(t)
	s := waitForLong(t, b, "the adopted prompt", func(s Snapshot) bool { return s.State == NeedsYou && len(s.Pending) == 1 })
	if !slices.ContainsFunc(s.Entries, func(e Entry) bool { return e.Kind == EntryUser && e.Text == "make the edit" }) {
		t.Fatalf("the adopted conversation lost the user's message: %+v", s.Entries)
	}
	if users := slices.IndexFunc(s.Entries, func(e Entry) bool { return e.Kind == EntryTool && e.Tool == "Write" }); provider == "" && users < 0 {
		t.Fatalf("the replay lost the edit: %+v", s.Entries)
	}
	b.Answer(s.Pending[0].ReqID, true, false, nil)
	got := waitForLong(t, b, "the adopted turn to end", func(s Snapshot) bool { return s.State == Done && strings.HasPrefix(lastAssistant(s), "decision") })
	allowed := strings.Contains(lastAssistant(got), "decision allow") || strings.Contains(lastAssistant(got), "decision accept")
	if !allowed || !strings.Contains(lastAssistant(got), "tool server ok") {
		t.Fatalf("reply %q", lastAssistant(got))
	}
}

func containerHub(t *testing.T) (*Hub, string) { return containerHubAt(t, "") }

func containerHubAt(t *testing.T, state string) (*Hub, string) {
	ct := os.Getenv("SWITCHBOARD_TEST_DOCKER")
	if ct == "" {
		t.Skip("SWITCHBOARD_TEST_DOCKER is not set")
	}
	d := host.NewDocker("probe", "", ct, "", "")
	ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
	defer cancel()
	info, err := d.Info(ctx)
	if err != nil {
		t.Fatal(err)
	}
	dir := t.TempDir()
	for _, b := range []struct{ out, pkg string }{{filepath.Join(dir, "fakeagent"), "./testdata/fakeagent"}, {filepath.Join(dir, helperName(info.OS, info.Arch)), "./cmd/switchboard-hostd"}} {
		cmd := exec.Command("go", "build", "-o", b.out, b.pkg)
		cmd.Env = append(os.Environ(), "CGO_ENABLED=0", "GOOS="+info.OS, "GOARCH="+info.Arch)
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("build %s: %v\n%s", b.pkg, err, out)
		}
	}
	t.Setenv("SWITCHBOARD_HOSTD_DIR", dir)
	fake, _ := os.ReadFile(filepath.Join(dir, "fakeagent"))
	fakeDir := info.Home + "/sbfake-" + newID()[:8]
	if err := d.MkdirAll(ctx, fakeDir, 0o755); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"claude", "codex"} {
		if err := d.WriteFile(ctx, fakeDir+"/"+name, fake, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	repoDir := "/tmp/sbrepo-" + newID()[:8]
	if _, err := host.Output(ctx, d, host.Cmd{Argv: []string{"sh", "-c", `mkdir -p "$1" && cd "$1" && git init -q -b main && git config user.email t@t && git config user.name t && echo one > a.txt && git add . && git commit -qm init`, "sh", repoDir}}); err != nil {
		t.Fatal(err)
	}
	h := newHub(map[string]string{}, state)
	if err := h.startMCP(); err != nil {
		t.Fatal(err)
	}
	c := HostConfig{Name: "vm", Kind: "docker", Container: ct,
		Accounts: []Account{{Name: "fake", Env: map[string]string{"PATH": fakeDir + ":/usr/local/bin:/usr/bin:/bin"}}}}
	h.UpdateSettings(func(s *Settings) { s.Hosts = []HostConfig{c} })
	h.applyHosts()
	t.Cleanup(func() {
		noteBuild()
		h.StopAll()
		relaunchDrop("vm")
		ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
		defer cancel()
		endLeftovers(ctx, host.NewDocker("probe", "", ct, "", ""), fakeDir)
	})
	waitHost(t)
	return h, repoDir
}

func TestAClaudeSessionInAContainerRunsThroughTheHelper(t *testing.T) {
	h, repoDir := containerHub(t)
	a, err := h.New(Meta{Title: "boxed", Cwd: repoDir, Host: "vm", Account: "fake", Mode: "default"}, false)
	if err != nil {
		t.Fatal(err)
	}
	s := runRemoteTurn(t, h, a)
	if got := lastAssistant(s); !strings.Contains(got, "decision allow") || !strings.Contains(got, "tool server ok") {
		t.Fatalf("reply %q", got)
	}
	c := computeChanges("vm", repoDir, s.Meta.Checkpoints, changeLimits)
	if c.err != "" || len(c.files) != 1 {
		t.Fatalf("changes %+v", c)
	}
	if out, err := h.loadReportFor("vm"); err != nil || !strings.Contains(out, "Host vm") {
		t.Fatalf("load %q %v", out, err)
	}
}

func TestARepoSentToAHostCarriesUncommittedWorkAndItsBranchComesBack(t *testing.T) {
	h, _ := remoteHub(t, true)
	src := t.TempDir()
	if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: src, Argv: []string{"sh", "-c",
		`git init -q -b main && git config user.email t@t && git config user.name t && echo one > a.txt && echo bye > gone.txt && git add . && git commit -qm init && echo two > a.txt && rm gone.txt && echo new > b.txt && echo x > ignored.log && echo '*.log' > .gitignore`}}); err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	info, _ := hosts.get("vm").Info(ctx)
	dest := info.Temp + "/sbsent-" + newID()[:8]
	t.Cleanup(func() { _ = hosts.get("vm").RemoveAll(context.Background(), dest) })
	if err := h.SendRepo("vm", src, dest); err != nil {
		t.Fatal(err)
	}
	b, err := hosts.get("vm").ReadFile(ctx, dest+"/a.txt", 0)
	if err != nil || string(b) != "two\n" {
		t.Fatalf("a.txt %q %v", b, err)
	}
	if _, err := hosts.get("vm").Stat(ctx, dest+"/b.txt"); err != nil {
		t.Fatal("the untracked file did not travel")
	}
	if _, err := hosts.get("vm").Stat(ctx, dest+"/ignored.log"); err == nil {
		t.Fatal("an ignored file travelled")
	}
	if _, err := hosts.get("vm").Stat(ctx, dest+"/gone.txt"); err == nil {
		t.Fatal("a file deleted on this Mac came back on the host")
	}
	if st, err := opsOn("vm").Git(dest, nil, "status", "--porcelain"); err != nil || !strings.Contains(st, "M  a.txt") || !strings.Contains(st, "A  b.txt") || !strings.Contains(st, "D  gone.txt") {
		t.Fatalf("the work on the host is not staged as it was: %q %v", st, err)
	}
	if got, ok := h.Settings().translateFolder("vm", src); !ok || got != dest {
		t.Fatalf("translate %q %v", got, ok)
	}
	if _, err := opsOn("vm").Git(dest, nil, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qam", "work on the host"); err != nil {
		t.Fatal(err)
	}
	if _, err := opsOn("vm").Git(dest, nil, "checkout", "-qb", "feature"); err != nil {
		t.Fatal(err)
	}
	a, err := h.New(Meta{Title: "sent", Cwd: dest, Host: "vm", Account: "fake"}, false)
	if err != nil {
		t.Fatal(err)
	}
	a.refreshBranch()
	if u := h.unfetched(a.Snapshot().Meta); !strings.Contains(u, "exist only on vm") {
		t.Fatalf("unfetched before the fetch: %q", u)
	}
	msg, err := h.FetchBranch(a)
	if err != nil {
		t.Fatal(err)
	}
	if log, err := git(src, nil, "log", "-1", "--format=%s", "feature"); err != nil || log != "work on the host" {
		t.Fatalf("fetched %q %v (%s)", log, err, msg)
	}
	if u := h.unfetched(a.Snapshot().Meta); u != "" {
		t.Fatalf("unfetched after the fetch: %q", u)
	}
}

func TestASessionUnderAnOlderHelperBuildIsAdoptedAfterAnUpdate(t *testing.T) {
	state := filepath.Join(settledDir(t), "state.json")
	h, repoDir, _ := remoteHubAt(t, true, state)
	a, err := h.New(Meta{Title: "old build", Cwd: repoDir, Host: "vm", Account: "fake", Mode: "default"}, false)
	if err != nil {
		t.Fatal(err)
	}
	go a.Send("make the edit")
	waitForLong(t, a, "the prompt", func(s Snapshot) bool { return s.State == NeedsYou && len(s.Pending) == 1 })
	id, ref := a.Snapshot().Meta.ID, a.Snapshot().Meta.HostProc
	h.StopAll()
	relaunchDrop("vm")

	dir := t.TempDir()
	oldDir := os.Getenv("SWITCHBOARD_HOSTD_DIR")
	entries, _ := os.ReadDir(oldDir)
	for _, e := range entries {
		b, _ := os.ReadFile(filepath.Join(oldDir, e.Name()))
		_ = os.WriteFile(filepath.Join(dir, e.Name()), append(b, []byte("update")...), 0o755)
	}
	t.Setenv("SWITCHBOARD_HOSTD_DIR", dir)

	h2 := newHub(map[string]string{}, state)
	if err := h2.startMCP(); err != nil {
		t.Fatal(err)
	}
	h2.applyHosts()
	t.Cleanup(func() { h2.StopAll() })
	waitHost(t)
	if b, _ := hostd.SplitRef(ref); b == "" || b == hosts.get("vm").(*hostd.Host).DaemonBuild() {
		t.Fatalf("the helper build did not change: %s", ref)
	}
	b := h2.Agents()[slices.IndexFunc(h2.Agents(), func(x *Agent) bool { return x.Snapshot().Meta.ID == id })]
	s := waitForLong(t, b, "the prompt adopted from the old helper", func(s Snapshot) bool { return s.State == NeedsYou && len(s.Pending) == 1 })
	b.Answer(s.Pending[0].ReqID, true, false, nil)
	waitForLong(t, b, "the turn to end", func(s Snapshot) bool {
		return s.State == Done && strings.HasPrefix(lastAssistant(s), "decision allow")
	})
}

func TestAnInstallRunsOnTheHostAndReportsItsOutput(t *testing.T) {
	h, _ := remoteHub(t, true)
	out, err := h.runInstall("vm", "echo installed-ok")
	if err != nil || !strings.Contains(out, "installed-ok") {
		t.Fatal(out, err)
	}
	if _, err := h.runInstall("vm", "echo nope >&2; exit 3"); err == nil || !strings.Contains(err.Error(), "nope") {
		t.Fatalf("failed install: %v", err)
	}
}

func TestCodexInAContainerRunsWithoutItsOwnSandbox(t *testing.T) {
	h, repoDir := containerHub(t)
	a, err := h.New(Meta{Title: "boxed codex", Provider: "codex", Cwd: repoDir, Host: "vm", Account: "fake", Mode: "default"}, false)
	if err != nil {
		t.Fatal(err)
	}
	s := runRemoteTurn(t, h, a)
	if got := lastAssistant(s); !strings.Contains(got, "sandbox danger-full-access") {
		t.Fatalf("reply %q", got)
	}
}

func TestFetchingABranchNeverOverwritesLocalCommits(t *testing.T) {
	h, _ := remoteHub(t, true)
	src := t.TempDir()
	if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: src, Argv: []string{"sh", "-c",
		`git init -q -b main && git config user.email t@t && git config user.name t && echo one > a.txt && git add . && git commit -qm init`}}); err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	info, _ := hosts.get("vm").Info(ctx)
	dest := info.Temp + "/sbsent-" + newID()[:8]
	t.Cleanup(func() { _ = hosts.get("vm").RemoveAll(context.Background(), dest) })
	if err := h.SendRepo("vm", src, dest); err != nil {
		t.Fatal(err)
	}
	if _, err := opsOn("vm").Git(dest, nil, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "on the host"); err != nil {
		t.Fatal(err)
	}
	for _, args := range [][]string{{"commit", "-q", "--allow-empty", "-m", "only here"}, {"checkout", "-qb", "other"}} {
		if _, err := git(src, nil, args...); err != nil {
			t.Fatal(err)
		}
	}
	a, err := h.New(Meta{Title: "on main", Cwd: dest, Host: "vm", Account: "fake"}, false)
	if err != nil {
		t.Fatal(err)
	}
	a.refreshBranch()
	msg, err := h.FetchBranch(a)
	if err != nil {
		t.Fatal(err)
	}
	if got, _ := git(src, nil, "log", "-1", "--format=%s", "main"); got != "only here" {
		t.Fatalf("local main now at %q (%s)", got, msg)
	}
	if got, _ := git(src, nil, "log", "-1", "--format=%s", "refs/remotes/vm/main"); got != "on the host" {
		t.Fatalf("the host's main landed at %q (%s)", got, msg)
	}
}

func helperSessionAfterATurn(t *testing.T) (*Hub, *Agent) {
	h, repoDir := remoteHub(t, true)
	a, err := h.New(Meta{Title: "kept up", Cwd: repoDir, Host: "vm", Account: "fake", Mode: "default"}, false)
	if err != nil {
		t.Fatal(err)
	}
	runRemoteTurn(t, h, a)
	if a.proc() == nil {
		t.Fatal("no process after the turn")
	}
	return h, a
}

func TestEditingAHostsConnectionKeepsItsRunningSessions(t *testing.T) {
	h, a := helperSessionAfterATurn(t)
	h.UpdateSettings(func(s *Settings) { s.Hosts[0].Target = "sbvm2" })
	h.applyHosts()
	waitHost(t)
	runRemoteTurn(t, h, a)
}

func TestEditingAHostsWakeCommandKeepsItsConnection(t *testing.T) {
	h, a := helperSessionAfterATurn(t)
	before := hosts.get("vm")
	h.UpdateSettings(func(s *Settings) { s.Hosts[0].Wake = "true"; s.Hosts[0].QuietHours = 48 })
	h.applyHosts()
	if hosts.get("vm") != before {
		t.Fatal("the host was replaced")
	}
	runRemoteTurn(t, h, a)
}

func TestAMessageWakesAHostClosedForBeingIdle(t *testing.T) {
	h, a := helperSessionAfterATurn(t)
	h.idleClose("vm")
	deadline := time.Now().Add(30 * time.Second)
	for hostState("vm") == host.Connected && time.Now().Before(deadline) {
		time.Sleep(20 * time.Millisecond)
	}
	if hostState("vm") == host.Connected {
		t.Fatal("the idle host is still connected")
	}
	runRemoteTurn(t, h, a)
}

func TestAnIdleCloseOverPlainSSHEndsAgentsQuietlyAndAMessageResumes(t *testing.T) {
	h, repoDir := remoteHub(t, false)
	a, err := h.New(Meta{Title: "plain", Cwd: repoDir, Host: "vm", Account: "fake", Mode: "default"}, false)
	if err != nil {
		t.Fatal(err)
	}
	runRemoteTurn(t, h, a)
	h.idleClose("vm")
	s := waitForLong(t, a, "the agent ending with the link", func(s Snapshot) bool { return a.proc() == nil })
	if s.State != Done {
		t.Fatalf("state %s after an idle close between turns", s.State)
	}
	runRemoteTurn(t, h, a)
}

func TestASessionStoppedOrRemovedBeforeItsHostReturnsIsNotAdopted(t *testing.T) {
	for _, how := range []string{"stop", "remove"} {
		t.Run(how, func(t *testing.T) {
			state := filepath.Join(settledDir(t), "state.json")
			h, repoDir, _ := remoteHubAt(t, true, state)
			a, err := h.New(Meta{Title: "left", Cwd: repoDir, Host: "vm", Account: "fake", Mode: "default"}, false)
			if err != nil {
				t.Fatal(err)
			}
			go a.Send("make the edit")
			waitForLong(t, a, "the prompt", func(s Snapshot) bool { return s.State == NeedsYou })
			id := a.Snapshot().Meta.ID
			_, procID := hostd.SplitRef(a.Snapshot().Meta.HostProc)
			h.StopAll()
			relaunchDrop("vm")

			h2 := newHub(map[string]string{}, state)
			if err := h2.startMCP(); err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { h2.StopAll() })
			b := h2.Agents()[slices.IndexFunc(h2.Agents(), func(x *Agent) bool { return x.Snapshot().Meta.ID == id })]
			if how == "stop" {
				b.Stop()
			} else {
				h2.Remove(b, false)
			}
			h2.applyHosts()
			waitHost(t)
			hh := hosts.get("vm").(*hostd.Host)
			deadline := time.Now().Add(30 * time.Second)
			for {
				procs, _ := hh.Procs(context.Background())
				if !slices.ContainsFunc(procs, func(p hostd.ProcInfo) bool { return p.Proc == procID && !p.Exited }) {
					break
				}
				if time.Now().After(deadline) {
					t.Fatal("the process still runs on the host")
				}
				time.Sleep(100 * time.Millisecond)
			}
			if s := b.Snapshot(); b.proc() != nil || (how == "stop" && s.State != Ended) {
				t.Fatalf("after the host returned: %s, process %v", s.State, b.proc() != nil)
			}
		})
	}
}

func TestFetchingABranchThisMacAlreadyHasSucceeds(t *testing.T) {
	h, _ := remoteHub(t, true)
	src := t.TempDir()
	if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: src, Argv: []string{"sh", "-c",
		`git init -q -b main && git config user.email t@t && git config user.name t && echo one > a.txt && git add . && git commit -qm init`}}); err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	info, _ := hosts.get("vm").Info(ctx)
	dest := info.Temp + "/sbsent-" + newID()[:8]
	t.Cleanup(func() { _ = hosts.get("vm").RemoveAll(context.Background(), dest) })
	if err := h.SendRepo("vm", src, dest); err != nil {
		t.Fatal(err)
	}
	if _, err := git(src, nil, "checkout", "-qb", "other"); err != nil {
		t.Fatal(err)
	}
	a, err := h.New(Meta{Title: "nothing new", Cwd: dest, Host: "vm", Account: "fake"}, false)
	if err != nil {
		t.Fatal(err)
	}
	a.refreshBranch()
	if msg, err := h.FetchBranch(a); err != nil {
		t.Fatalf("%v (%s)", err, msg)
	}
}

func TestSendingARepoWhoseBranchIsTheHostsDefaultWorksAndRetries(t *testing.T) {
	h, _ := remoteHub(t, true)
	src := t.TempDir()
	if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: src, Argv: []string{"sh", "-c",
		`git init -q -b master && git config user.email t@t && git config user.name t && echo one > a.txt && git add . && git commit -qm init`}}); err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	info, _ := hosts.get("vm").Info(ctx)
	dest := info.Temp + "/sbsent-" + newID()[:8]
	t.Cleanup(func() { _ = hosts.get("vm").RemoveAll(context.Background(), dest) })
	if err := h.SendRepo("vm", src, dest); err != nil {
		t.Fatal(err)
	}
	if b, err := hosts.get("vm").ReadFile(ctx, dest+"/a.txt", 0); err != nil || string(b) != "one\n" {
		t.Fatalf("a.txt %q %v", b, err)
	}
}

func TestAFailedSendLeavesNothingBehind(t *testing.T) {
	h, _ := remoteHub(t, true)
	ctx := context.Background()
	info, _ := hosts.get("vm").Info(ctx)
	dest := info.Temp + "/sbsent-" + newID()[:8]
	if err := h.SendRepo("vm", t.TempDir(), dest); err == nil {
		t.Fatal("sent a folder that is not a repo")
	}
	if _, err := hosts.get("vm").Stat(ctx, dest); err == nil {
		t.Fatal("a failed send left its folder on the host")
	}
}

func TestAContainerSessionUnderAnOlderHelperBuildIsAdoptedAfterAnUpdate(t *testing.T) {
	state := filepath.Join(settledDir(t), "state.json")
	h, repoDir := containerHubAt(t, state)
	a, err := h.New(Meta{Title: "boxed", Cwd: repoDir, Host: "vm", Account: "fake", Mode: "default"}, false)
	if err != nil {
		t.Fatal(err)
	}
	go a.Send("make the edit")
	waitForLong(t, a, "the prompt", func(s Snapshot) bool { return s.State == NeedsYou && len(s.Pending) == 1 })
	id := a.Snapshot().Meta.ID
	h.StopAll()
	relaunchDrop("vm")
	dir := t.TempDir()
	old := os.Getenv("SWITCHBOARD_HOSTD_DIR")
	entries, _ := os.ReadDir(old)
	for _, e := range entries {
		b, _ := os.ReadFile(filepath.Join(old, e.Name()))
		_ = os.WriteFile(filepath.Join(dir, e.Name()), append(b, []byte("update")...), 0o755)
	}
	t.Setenv("SWITCHBOARD_HOSTD_DIR", dir)
	h2 := newHub(map[string]string{}, state)
	if err := h2.startMCP(); err != nil {
		t.Fatal(err)
	}
	h2.applyHosts()
	t.Cleanup(func() { h2.StopAll(); relaunchDrop("vm") })
	waitHost(t)
	b := h2.Agents()[slices.IndexFunc(h2.Agents(), func(x *Agent) bool { return x.Snapshot().Meta.ID == id })]
	s := waitForLong(t, b, "the prompt adopted from the old helper", func(s Snapshot) bool { return s.State == NeedsYou && len(s.Pending) == 1 })
	b.Answer(s.Pending[0].ReqID, true, false, nil)
	waitForLong(t, b, "the turn to end", func(s Snapshot) bool {
		return s.State == Done && strings.HasPrefix(lastAssistant(s), "decision allow")
	})
}

func TestAProcessWhoseLogWasCutIsAdoptedWithTheGapMarked(t *testing.T) {
	h, repoDir := remoteHub(t, true)
	hh := hosts.get("vm").(*hostd.Host)
	p, err := hh.Start(host.Spec{Argv: []string{"sh", "-c", `yes 0123456789012345678901234567890123456789 | head -c 70000000; cat`}}, func([]byte) {})
	if err != nil {
		t.Fatal(err)
	}
	ref := p.(interface{ Ref() string }).Ref()
	_, id := hostd.SplitRef(ref)
	deadline := time.Now().Add(time.Minute)
	for {
		procs, _ := hh.Procs(context.Background())
		if i := slices.IndexFunc(procs, func(x hostd.ProcInfo) bool { return x.Proc == id }); i >= 0 && procs[i].Cut {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("the log was never cut")
		}
		time.Sleep(200 * time.Millisecond)
	}
	hh.Detach()
	waitHost(t)
	a := wallSession(t, h, Meta{Title: "too long", Cwd: repoDir, Host: "vm", HostProc: ref, Launched: true})
	h.adopt(a)
	s := a.Snapshot()
	if s.State == Interrupted || s.Meta.HostProc != ref {
		t.Fatalf("the adopt gave up: %s %q", s.State, s.Meta.HostProc)
	}
	if !slices.ContainsFunc(s.Entries, func(e Entry) bool { return e.Kind == EntryNote && e.Text == "Earlier output is not available." }) {
		t.Fatal("the transcript does not mark the missing output")
	}
	procs, _ := hh.Procs(context.Background())
	if !slices.ContainsFunc(procs, func(x hostd.ProcInfo) bool { return x.Proc == id && !x.Exited }) {
		t.Fatal("the process no longer runs on the host")
	}
}

func TestQuittingWhileAStopOnQuitHostIsAwayEndsItsAgentsWhenItReturns(t *testing.T) {
	state := filepath.Join(settledDir(t), "state.json")
	h, repoDir, _ := remoteHubAt(t, true, state)
	h.UpdateSettings(func(s *Settings) { s.Hosts[0].StopOnQuit = true })
	h.applyHosts()
	a, err := h.New(Meta{Title: "ends on quit", Cwd: repoDir, Host: "vm", Account: "fake", Mode: "default"}, false)
	if err != nil {
		t.Fatal(err)
	}
	go a.Send("make the edit")
	waitForLong(t, a, "the prompt", func(s Snapshot) bool { return s.State == NeedsYou })
	_, procID := hostd.SplitRef(a.Snapshot().Meta.HostProc)
	h.idleClose("vm")
	for hostState("vm") == host.Connected {
		time.Sleep(20 * time.Millisecond)
	}
	h.StopAll()
	relaunchDrop("vm")

	h2 := newHub(map[string]string{}, state)
	if err := h2.startMCP(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { h2.StopAll() })
	h2.applyHosts()
	waitHost(t)
	hh := hosts.get("vm").(*hostd.Host)
	deadline := time.Now().Add(30 * time.Second)
	for {
		procs, _ := hh.Procs(context.Background())
		if !slices.ContainsFunc(procs, func(p hostd.ProcInfo) bool { return p.Proc == procID && !p.Exited }) {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("the agent still runs on the host")
		}
		time.Sleep(100 * time.Millisecond)
	}
}

func TestALargeRepoTravelsInPiecesThroughTheHelper(t *testing.T) {
	old := host.ChunkSize
	host.ChunkSize = 1 << 20
	t.Cleanup(func() { host.ChunkSize = old })
	h, _ := remoteHub(t, true)
	src := t.TempDir()
	big := make([]byte, 20<<20)
	for i := range big {
		big[i] = byte(i*7 + i/1000)
	}
	_ = os.WriteFile(filepath.Join(src, "big.bin"), big, 0o644)
	if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: src, Argv: []string{"sh", "-c",
		`git init -q -b main && git config user.email t@t && git config user.name t && git add . && git commit -qm init`}}); err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	info, _ := hosts.get("vm").Info(ctx)
	dest := info.Temp + "/sbsent-" + newID()[:8]
	t.Cleanup(func() { _ = hosts.get("vm").RemoveAll(context.Background(), dest) })
	if err := h.SendRepo("vm", src, dest); err != nil {
		t.Fatal(err)
	}
	got, err := hosts.get("vm").ReadFile(ctx, dest+"/big.bin", 0)
	if err != nil || !bytes.Equal(got, big) {
		t.Fatalf("read %d bytes, %v", len(got), err)
	}
}

func TestFilesCopyInPiecesBothWaysWithAndWithoutTheHelper(t *testing.T) {
	old := host.ChunkSize
	host.ChunkSize = 64 << 10
	t.Cleanup(func() { host.ChunkSize = old })
	for _, helper := range []bool{false, true} {
		remoteHub(t, helper)
		vm, local := hosts.get("vm"), hosts.get("")
		ctx := context.Background()
		for _, size := range []int{0, 3 * host.ChunkSize, 3*host.ChunkSize + 5} {
			data := make([]byte, size)
			for i := range data {
				data[i] = byte(i*13 + i/977)
			}
			src := filepath.Join(t.TempDir(), "src")
			_ = os.WriteFile(src, data, 0o600)
			mid, err := vm.TempFile(ctx, "sbcopy-")
			if err != nil {
				t.Fatal(err)
			}
			if err := host.CopyBetween(ctx, local, src, vm, mid); err != nil {
				t.Fatalf("helper %v, %d bytes to the host: %v", helper, size, err)
			}
			back := filepath.Join(t.TempDir(), "back")
			if err := host.CopyBetween(ctx, vm, mid, local, back); err != nil {
				t.Fatalf("helper %v, %d bytes back: %v", helper, size, err)
			}
			_ = vm.Remove(ctx, mid)
			got, _ := os.ReadFile(back)
			if !bytes.Equal(got, data) {
				t.Fatalf("helper %v, %d bytes: got %d bytes back that differ", helper, size, len(got))
			}
		}
	}
}

func TestRemovingAHostAndAddingItBackKeepsItsRunningSessions(t *testing.T) {
	h, a := helperSessionAfterATurn(t)
	var c HostConfig
	h.UpdateSettings(func(s *Settings) { c, s.Hosts = s.Hosts[0], nil })
	h.applyHosts()
	h.UpdateSettings(func(s *Settings) { s.Hosts = append(s.Hosts, c) })
	h.applyHosts()
	waitHost(t)
	runRemoteTurn(t, h, a)
}

func TestAConnectionChangeThatFailsAndIsFixedKeepsItsRunningSessions(t *testing.T) {
	h, a := helperSessionAfterATurn(t)
	var good HostConfig
	h.UpdateSettings(func(s *Settings) { good = s.Hosts[0]; s.Hosts[0].Preset, s.Hosts[0].Workspace = "nosuchpreset", "w" })
	h.applyHosts()
	if _, ok := hosts.get("vm").(*failedHost); !ok {
		t.Fatalf("the bad setting made %T", hosts.get("vm"))
	}
	h.UpdateSettings(func(s *Settings) { s.Hosts[0] = good })
	h.applyHosts()
	waitHost(t)
	runRemoteTurn(t, h, a)
}

func relaunchDrop(name string) {
	hosts.drop(name)
	hosts.mu.Lock()
	delete(hosts.retired, name)
	hosts.mu.Unlock()
}

func TestASessionStoppedOrRemovedWhileItsHostIsAwayStaysEndedThroughAQuit(t *testing.T) {
	for _, how := range []string{"stop", "remove"} {
		t.Run(how, func(t *testing.T) {
			state := filepath.Join(settledDir(t), "state.json")
			h, repoDir, _ := remoteHubAt(t, true, state)
			a, err := h.New(Meta{Title: "ended", Cwd: repoDir, Host: "vm", Account: "fake", Mode: "default"}, false)
			if err != nil {
				t.Fatal(err)
			}
			go a.Send("make the edit")
			waitForLong(t, a, "the prompt", func(s Snapshot) bool { return s.State == NeedsYou })
			id := a.Snapshot().Meta.ID
			_, procID := hostd.SplitRef(a.Snapshot().Meta.HostProc)
			h.idleClose("vm")
			for hostState("vm") == host.Connected {
				time.Sleep(20 * time.Millisecond)
			}
			if how == "stop" {
				a.Stop()
			} else {
				h.Remove(a, false)
			}
			h.StopAll()
			relaunchDrop("vm")

			h2 := newHub(map[string]string{}, state)
			if err := h2.startMCP(); err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { h2.StopAll() })
			h2.applyHosts()
			waitHost(t)
			hh := hosts.get("vm").(*hostd.Host)
			deadline := time.Now().Add(30 * time.Second)
			for {
				procs, _ := hh.Procs(context.Background())
				if !slices.ContainsFunc(procs, func(p hostd.ProcInfo) bool { return p.Proc == procID && !p.Exited }) {
					break
				}
				if time.Now().After(deadline) {
					t.Fatal("the process still runs on the host")
				}
				time.Sleep(100 * time.Millisecond)
			}
			if i := slices.IndexFunc(h2.Agents(), func(x *Agent) bool { return x.Snapshot().Meta.ID == id }); i >= 0 {
				b := h2.Agents()[i]
				time.Sleep(time.Second)
				if s := b.Snapshot(); how == "remove" || s.State != Ended || b.proc() != nil {
					t.Fatalf("after relaunch: %s, process %v", s.State, b.proc() != nil)
				}
			}
		})
	}
}

func TestStartingASessionOnAHostLeavesThisMacsLastFolder(t *testing.T) {
	h, repoDir := remoteHub(t, false)
	h.UpdateSettings(func(s *Settings) { s.LastCwd = "/Users/u/app" })
	if _, err := h.New(Meta{Title: "far", Cwd: repoDir, Host: "vm", Account: "fake"}, false); err != nil {
		t.Fatal(err)
	}
	if got := h.Settings().LastCwd; got != "/Users/u/app" {
		t.Fatalf("this Mac's last folder became %q", got)
	}
}

func TestARepoPairWrittenWithATildeOnTheHostSideIsFound(t *testing.T) {
	h, _ := remoteHub(t, true)
	ctx := context.Background()
	info, _ := hosts.get("vm").Info(ctx)
	name := "sbpair-" + newID()[:8]
	if err := hosts.get("vm").MkdirAll(ctx, info.Home+"/"+name, 0o755); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = hosts.get("vm").RemoveAll(context.Background(), info.Home+"/"+name) })
	local := t.TempDir()
	h.UpdateSettings(func(s *Settings) { s.Hosts[0].Repos = []RepoMap{{Local: local, Remote: "~/" + name + "/"}} })
	dir, err := h.startFolder("vm", local)
	if err != nil {
		t.Fatal(err)
	}
	if real, _ := hostReal("vm", info.Home+"/"+name); dir != real {
		t.Fatalf("the pair led to %q, want %q", dir, real)
	}
	if got, ok := h.localClone(Meta{Host: "vm", Repo: dir}); !ok || got != local {
		t.Fatalf("the clone paired with %s is %q %v", dir, got, ok)
	}
	if !h.knownFolder("vm", dir) {
		t.Fatal("a folder inside a paired repo is not a known folder")
	}
}

func TestFetchingABranchCheckedOutInAnotherWorktreeLeavesIt(t *testing.T) {
	h, _ := remoteHub(t, true)
	src := t.TempDir()
	if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: src, Argv: []string{"sh", "-c",
		`git init -q -b main && git config user.email t@t && git config user.name t && echo one > a.txt && git add . && git commit -qm A && echo two > a.txt && git commit -qam B`}}); err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	info, _ := hosts.get("vm").Info(ctx)
	dest := info.Temp + "/sbsent-" + newID()[:8]
	t.Cleanup(func() { _ = hosts.get("vm").RemoveAll(context.Background(), dest) })
	if err := h.SendRepo("vm", src, dest); err != nil {
		t.Fatal(err)
	}
	wt := filepath.Join(settledDir(t), "wt")
	if _, err := host.Output(ctx, &host.Local{}, host.Cmd{Dir: src, Argv: []string{"sh", "-c",
		`git reset -q --hard HEAD~1 && git checkout -qb other && git worktree add -q "$0" main`, wt}}); err != nil {
		t.Fatal(err)
	}
	a, err := h.New(Meta{Title: "linked", Cwd: dest, Host: "vm", Account: "fake"}, false)
	if err != nil {
		t.Fatal(err)
	}
	a.refreshBranch()
	if msg, err := h.FetchBranch(a); err != nil {
		t.Fatalf("%v (%s)", err, msg)
	}
	if got, _ := git(src, nil, "log", "-1", "--format=%s", "main"); got != "A" {
		t.Fatalf("main, checked out in another worktree, moved to %q", got)
	}
	if got, _ := git(src, nil, "log", "-1", "--format=%s", "refs/remotes/vm/main"); got != "B" {
		t.Fatalf("the host's main landed at %q", got)
	}
	if st, _ := git(wt, nil, "status", "--porcelain"); st != "" {
		t.Fatalf("the linked worktree changed: %q", st)
	}
}

func TestAdoptingASessionDoesNotReportWhatWasReportedBeforeTheQuit(t *testing.T) {
	state := filepath.Join(settledDir(t), "state.json")
	h, repoDir, _ := remoteHubAt(t, true, state)
	h.Dispatcher.mu.Lock()
	h.Dispatcher.State = Working
	h.Dispatcher.mu.Unlock()
	a, err := h.New(Meta{Title: "kept", Cwd: repoDir, Host: "vm", Account: "fake", Mode: "default", Parent: "dispatcher"}, false)
	if err != nil {
		t.Fatal(err)
	}
	go a.Send("make the edit")
	s := waitForLong(t, a, "the prompt", func(s Snapshot) bool { return s.State == NeedsYou && len(s.Pending) == 1 })
	a.Answer(s.Pending[0].ReqID, true, false, nil)
	waitForLong(t, a, "turn end", func(s Snapshot) bool { return s.State == Done })
	id := a.Snapshot().Meta.ID
	h.StopAll()
	relaunchDrop("vm")

	h2 := newHub(map[string]string{}, state)
	h2.Dispatcher.mu.Lock()
	h2.Dispatcher.State = Working
	h2.Dispatcher.mu.Unlock()
	if err := h2.startMCP(); err != nil {
		t.Fatal(err)
	}
	h2.applyHosts()
	t.Cleanup(func() { h2.StopAll() })
	b := h2.Agents()[slices.IndexFunc(h2.Agents(), func(x *Agent) bool { return x.Snapshot().Meta.ID == id })]
	waitHost(t)
	got := waitForLong(t, b, "adopted ready", func(s Snapshot) bool { return s.State == Done && s.Activity == "" && len(s.Entries) > 0 })
	time.Sleep(2 * time.Second)
	h2.mu.Lock()
	rs := slices.Clone(h2.reports)
	h2.mu.Unlock()
	t.Logf("state %v pending %d entries %d", got.State, len(got.Pending), len(got.Entries))
	for _, r := range rs {
		t.Logf("report: %s", r)
	}
	if slices.ContainsFunc(rs, func(r string) bool { return strings.Contains(r, "needs the user") }) {
		t.Errorf("adopting a session whose prompt was already answered reported it needs the user")
	}
	if slices.ContainsFunc(rs, func(r string) bool { return strings.Contains(r, "finished its turn") }) {
		t.Errorf("adopting a session reported again a turn that ended before the quit")
	}
}

func TestCommandsOnAHostGetItsLoginEnvironment(t *testing.T) {
	for _, helper := range []bool{false, true} {
		remoteHub(t, helper)
		ctx := context.Background()
		info, _ := hosts.get("vm").Info(ctx)
		if !slices.ContainsFunc(info.Env, func(kv string) bool { return strings.HasPrefix(kv, "LESSOPEN=") }) {
			t.Skip("the test host sets no LESSOPEN in its login shell")
		}
		out, err := host.Output(ctx, hosts.get("vm"), host.Cmd{Argv: []string{"sh", "-c", `printf %s "${LESSOPEN:+set}"`}})
		if err != nil || string(out) != "set" {
			t.Fatalf("helper %v: a variable from the login shell is %q %v", helper, out, err)
		}
	}
}

func TestTheHelperRunsOutsideTheSSHLoginSession(t *testing.T) {
	spec := os.Getenv("SWITCHBOARD_TEST_SSH")
	if spec == "" {
		t.Skip("SWITCHBOARD_TEST_SSH is not set")
	}
	_ = exec.Command("ssh", append(strings.Fields(spec), "pkill -f '[s]witchboard-hostd.* daemon '; true")...).Run()
	remoteHub(t, true)
	ctx := context.Background()
	info, _ := hosts.get("vm").Info(ctx)
	if info.OS != "linux" {
		t.Skip("not a Linux host")
	}
	if _, err := host.Output(ctx, hosts.get("vm"), host.Cmd{Argv: []string{"sh", "-c", "command -v systemd-run"}}); err != nil {
		t.Skip("no systemd-run on the host")
	}
	out, err := host.Output(ctx, hosts.get("vm"), host.Cmd{Argv: []string{"cat", "/proc/self/cgroup"}})
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(string(out), "/session-") {
		t.Fatalf("the helper runs in the ssh login's session scope, which logind may end with the login: %s", out)
	}
}

func TestQuittingClosesEachHostsConnection(t *testing.T) {
	for _, helper := range []bool{false, true} {
		h, _ := remoteHub(t, helper)
		var s *host.SSH
		switch hh := hosts.get("vm").(type) {
		case *host.SSH:
			s = hh
		case *hostd.Host:
			s, _ = hh.Base.(*host.SSH)
		}
		if s == nil || s.State() != host.Connected {
			t.Fatalf("helper %v: no live ssh connection to check", helper)
		}
		h.StopAll()
		for deadline := time.Now().Add(10 * time.Second); s.State() == host.Connected; time.Sleep(20 * time.Millisecond) {
			if time.Now().After(deadline) {
				t.Fatalf("helper %v: the ssh connection outlived the quit", helper)
			}
		}
	}
}

func TestAHelperSessionPickedUpWithoutTheHelperIsEndedNotLeftBesideANewOne(t *testing.T) {
	state := filepath.Join(settledDir(t), "state.json")
	h, repoDir, _ := remoteHubAt(t, true, state)
	a, err := h.New(Meta{Title: "kept", Cwd: repoDir, Host: "vm", Account: "fake", Mode: "default"}, false)
	if err != nil {
		t.Fatal(err)
	}
	go a.Send("make the edit")
	waitForLong(t, a, "the prompt", func(s Snapshot) bool { return s.State == NeedsYou })
	ref := a.Snapshot().Meta.HostProc
	build, procID := hostd.SplitRef(ref)
	id := a.Snapshot().Meta.ID
	h.StopAll()
	relaunchDrop("vm")

	h2 := newHub(map[string]string{}, state)
	h2.UpdateSettings(func(s *Settings) { s.Hosts[0].PlainSSH = true })
	if err := h2.startMCP(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { h2.StopAll() })
	h2.applyHosts()
	waitHost(t)
	b := h2.Agents()[slices.IndexFunc(h2.Agents(), func(x *Agent) bool { return x.Snapshot().Meta.ID == id })]
	waitForLong(t, b, "the session given up", func(s Snapshot) bool { return s.Meta.HostProc == "" })
	ctx := context.Background()
	hh, err := dialHelper(ctx, hosts.get("vm"), "vm", build)
	if err != nil {
		t.Fatal(err)
	}
	defer hh.Close()
	deadline := time.Now().Add(30 * time.Second)
	for {
		procs, _ := hh.Procs(ctx)
		if !slices.ContainsFunc(procs, func(p hostd.ProcInfo) bool { return p.Proc == procID && !p.Exited }) {
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("the agent %s still runs under the helper, beside any resume", ref)
		}
		time.Sleep(200 * time.Millisecond)
	}
}

func TestFetchingFromAHostNamedLikeARemoteLeavesThatRemotesBranches(t *testing.T) {
	h, _ := remoteHub(t, true)
	src := t.TempDir()
	if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: src, Argv: []string{"sh", "-c",
		`git init -q -b main && git config user.email t@t && git config user.name t && echo one > a.txt && git add . && git commit -qm A && echo two > a.txt && git commit -qam B`}}); err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	info, _ := hosts.get("vm").Info(ctx)
	dest := info.Temp + "/sbsent-" + newID()[:8]
	t.Cleanup(func() { _ = hosts.get("vm").RemoveAll(context.Background(), dest) })
	if err := h.SendRepo("vm", src, dest); err != nil {
		t.Fatal(err)
	}
	if _, err := host.Output(ctx, &host.Local{}, host.Cmd{Dir: src, Argv: []string{"sh", "-c",
		`git reset -q --hard HEAD~1 && git remote add vm https://example.invalid/r.git && git update-ref refs/remotes/vm/main HEAD`}}); err != nil {
		t.Fatal(err)
	}
	a, err := h.New(Meta{Title: "named", Cwd: dest, Host: "vm", Account: "fake"}, false)
	if err != nil {
		t.Fatal(err)
	}
	a.refreshBranch()
	if msg, err := h.FetchBranch(a); err != nil {
		t.Fatalf("%v (%s)", err, msg)
	}
	if got, _ := git(src, nil, "log", "-1", "--format=%s", "refs/remotes/vm/main"); got != "A" {
		t.Fatalf("the remote vm's main moved to %q", got)
	}
	if got, _ := git(src, nil, "log", "-1", "--format=%s", "refs/remotes/switchboard-vm/main"); got != "B" {
		t.Fatalf("the host's main landed at %q", got)
	}
}
