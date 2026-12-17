package main

import (
	"context"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"testing"
	"time"

	"switchboard/host"
)

func TestAClaudeHandOffStartsACloudSessionNoticesItsBranchAndBringsItBack(t *testing.T) {
	var sent, from string
	createClaudeCloud = func(_ context.Context, _, _ string, _ []string, ref, text string) (string, error) {
		sent, from = text, ref
		return "session_01X", nil
	}
	t.Cleanup(func() { createClaudeCloud = claudeCloud })

	root := t.TempDir()
	origin, clone, other := filepath.Join(root, "origin.git"), filepath.Join(root, "clone"), filepath.Join(root, "other")
	for _, args := range [][]string{
		{"init", "-q", "--bare", "-b", "main", origin},
		{"clone", "-q", origin, clone},
	} {
		if _, err := git(root, nil, args...); err != nil {
			t.Fatal(err)
		}
	}
	for _, args := range [][]string{{"config", "user.email", "t@t"}, {"config", "user.name", "t"}, {"commit", "-q", "--allow-empty", "-m", "init"}, {"push", "-q", "origin", "main"}} {
		if _, err := git(clone, nil, args...); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("SWITCHBOARD_FAKE", "claude")
	self, _ := os.Executable()
	h := newHub(map[string]string{"claude": self}, "")
	a, err := h.StartCloud(Meta{Cwd: clone, Mode: "default"}, "fix the bug")
	if err != nil {
		t.Fatal(err)
	}
	want := a.Snapshot().Meta.Cloud.Want
	if !strings.HasPrefix(sent, "fix the bug") || !strings.Contains(sent, want) || !strings.HasPrefix(want, "claude/switchboard-") {
		t.Fatalf("sent %q, branch %q", sent, want)
	}
	if from != "main" {
		t.Fatalf("the cloud session starts from %q, want the pushed branch main", from)
	}
	if c := a.Snapshot().Meta.Cloud; c == nil || c.ID != "session_01X" || c.Done {
		t.Fatalf("cloud %+v", c)
	}
	if s := a.Snapshot(); s.State != Working {
		t.Fatalf("a hand off that just started shows %s", s.State)
	}
	if !a.Snapshot().CostUnknown {
		t.Fatal("a cloud tile reports a known cost")
	}
	h.checkCloud(a)
	if a.Snapshot().Meta.Cloud.Branch != "" {
		t.Fatal("a branch before any push")
	}
	for _, args := range [][]string{{"clone", "-q", origin, other}} {
		if _, err := git(root, nil, args...); err != nil {
			t.Fatal(err)
		}
	}
	for _, args := range [][]string{{"config", "user.email", "t@t"}, {"config", "user.name", "t"}, {"checkout", "-qb", "claude/someone-else"}, {"commit", "-q", "--allow-empty", "-m", "not ours"}, {"push", "-q", "origin", "claude/someone-else"}} {
		if _, err := git(other, nil, args...); err != nil {
			t.Fatal(err)
		}
	}
	h.checkCloud(a)
	if a.Snapshot().Meta.Cloud.Branch != "" {
		t.Fatal("took another session's branch")
	}
	for _, args := range [][]string{{"checkout", "-qb", want}, {"commit", "-q", "--allow-empty", "-m", "fixed"}, {"push", "-q", "origin", want}} {
		if _, err := git(other, nil, args...); err != nil {
			t.Fatal(err)
		}
	}
	h.checkCloud(a)
	if c := a.Snapshot().Meta.Cloud; c.Branch != want {
		t.Fatalf("after push %+v", c)
	}
	msg, err := h.BringBack(a)
	if err != nil || !strings.Contains(msg, want) {
		t.Fatal(msg, err)
	}
	var local *Agent
	for _, b := range h.Agents() {
		if b != a {
			local = b
		}
	}
	if local == nil || local.Snapshot().Meta.Cloud != nil {
		t.Fatal("no local session")
	}
	if log, _ := git(local.Snapshot().Meta.Cwd, nil, "log", "-1", "--format=%s"); log != "fixed" {
		t.Fatalf("local worktree at %q", log)
	}
	if got, want := local.Snapshot().Meta.Repo, repoRoot("", clone); got != want {
		t.Fatalf("the local session's repo is %q, want the clone %q", got, want)
	}
	local.Stop()
}

func TestTwoCodexHandOffsAtOnceTrackTheirOwnTasks(t *testing.T) {
	dir := t.TempDir()
	tasks := filepath.Join(dir, "tasks")
	fake := filepath.Join(dir, "codex")
	script := `#!/bin/sh
tasks='` + tasks + `'
case "$1 $2" in
"cloud list") printf '{"tasks":[' ; sep=''; while IFS='|' read -r id title; do printf '%s{"id":"%s","url":"https://x/%s","title":"%s","status":"pending"}' "$sep" "$id" "$id" "$title"; sep=','; done < "$tasks" 2>/dev/null; printf ']}\n' ;;
"cloud exec") sleep 0.3; for last in "$@"; do :; done; echo "task_$(date +%s%N)|$last" >> "$tasks" ;;
esac
`
	if err := os.WriteFile(fake, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	repoDir := t.TempDir()
	if _, err := git(repoDir, nil, "init", "-q"); err != nil {
		t.Fatal(err)
	}
	if _, err := git(repoDir, nil, "remote", "add", "origin", "https://github.com/acme/app.git"); err != nil {
		t.Fatal(err)
	}
	h := newHub(map[string]string{"codex": fake}, "")
	h.UpdateSettings(func(s *Settings) {
		s.Cloud.CodexEnv, s.Cloud.CodexRepos, s.Cloud.Cap = "env_1", []string{"git@github.com:acme/app.git"}, 5
	})
	var wg sync.WaitGroup
	ids := make([]string, 2)
	for i, prompt := range []string{"first task", "second task"} {
		wg.Add(1)
		go func() {
			defer wg.Done()
			a, err := h.StartCloud(Meta{Provider: "codex", Cwd: repoDir}, prompt)
			if err != nil {
				t.Error(err)
				return
			}
			ids[i] = a.Snapshot().Meta.Cloud.ID
		}()
	}
	wg.Wait()
	if ids[0] == "" || ids[0] == ids[1] {
		t.Fatalf("task ids %q", ids)
	}
}

func TestACodexHandOffPicksItsTaskByTitleOrRefusesToGuess(t *testing.T) {
	two := []codexTask{{ID: "a", Title: "Fix the login form"}, {ID: "b", Title: "Write release notes"}}
	if got, err := pickCodexTask(two, "Write release notes\nfor 1.2"); err != nil || got.ID != "b" {
		t.Fatalf("picked %+v %v", got, err)
	}
	if _, err := pickCodexTask(two, "Something else"); err == nil {
		t.Fatal("guessed between two tasks")
	}
}

func TestCloudTextThatLooksLikeAFlagIsSentAsText(t *testing.T) {
	dir := t.TempDir()
	argsFile, inFile := filepath.Join(dir, "args"), filepath.Join(dir, "stdin")
	fake := filepath.Join(dir, "claude")
	_ = os.WriteFile(fake, []byte("#!/bin/sh\nprintf '%s\\n' \"$@\" > '"+argsFile+"'\ncat > '"+inFile+"'\necho '{\"ok\":true}'\n"), 0o755)
	h := newHub(map[string]string{"claude": fake}, "")
	a := wallSession(t, h, Meta{Title: "cloud", Cwd: dir, Cloud: &CloudRef{Kind: "claude", ID: "session_1"}})
	if err := h.cloudSend(a, "--dangerously-skip-permissions please"); err != nil {
		t.Fatal(err)
	}
	args, _ := os.ReadFile(argsFile)
	in, _ := os.ReadFile(inFile)
	if strings.Contains(string(args), "please") || !strings.Contains(string(in), "--dangerously-skip-permissions please") {
		t.Fatalf("args %q stdin %q", args, in)
	}

	codexArgs := filepath.Join(dir, "codex-args")
	codex := filepath.Join(dir, "codex")
	_ = os.WriteFile(codex, []byte("#!/bin/sh\ncase \"$1 $2\" in\n\"cloud exec\") printf '%s\\n' \"$@\" > '"+codexArgs+"'; echo 't|x' > '"+dir+"/tasks' ;;\n\"cloud list\") if [ -f '"+dir+"/tasks' ]; then echo '{\"tasks\":[{\"id\":\"t\",\"url\":\"https://x/t\",\"title\":\"x\",\"status\":\"pending\"}]}'; else echo '{\"tasks\":[]}'; fi ;;\nesac\n"), 0o755)
	repoDir := t.TempDir()
	_, _ = git(repoDir, nil, "init", "-q")
	_, _ = git(repoDir, nil, "remote", "add", "origin", "https://github.com/acme/app.git")
	h2 := newHub(map[string]string{"codex": codex}, "")
	h2.UpdateSettings(func(s *Settings) {
		s.Cloud.CodexEnv, s.Cloud.CodexRepos = "env_1", []string{"https://github.com/acme/app"}
	})
	if _, err := h2.StartCloud(Meta{Provider: "codex", Cwd: repoDir}, "-v do the thing"); err != nil {
		t.Fatal(err)
	}
	got, _ := os.ReadFile(codexArgs)
	lines := strings.Split(strings.TrimSpace(string(got)), "\n")
	if len(lines) < 2 || lines[len(lines)-2] != "--" || lines[len(lines)-1] != "-v do the thing" {
		t.Fatalf("codex args %q", lines)
	}
}

func TestASnapshotsCloudStateIsItsOwnCopy(t *testing.T) {
	h := newHub(nil, "")
	a := wallSession(t, h, Meta{Title: "up", Cwd: t.TempDir(), Cloud: &CloudRef{Kind: "codex", ID: "t1"}})
	s := a.Snapshot()
	a.mu.Lock()
	a.Meta.Cloud.Status = "completed"
	a.mu.Unlock()
	if s.Meta.Cloud.Status != "" {
		t.Fatal("a snapshot shares its cloud state with the live session")
	}
}

func TestAFollowUpReportsAPushOnlyWhenItsBranchMovesAgain(t *testing.T) {
	dir := t.TempDir()
	origin, clone := filepath.Join(dir, "origin.git"), filepath.Join(dir, "clone")
	run := func(d string, args ...string) {
		t.Helper()
		if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: d, Argv: append([]string{"git", "-c", "user.email=t@t", "-c", "user.name=t"}, args...)}); err != nil {
			t.Fatal(args, err)
		}
	}
	run(dir, "init", "-q", "--bare", "-b", "main", origin)
	run(dir, "clone", "-q", origin, clone)
	run(clone, "commit", "-q", "--allow-empty", "-m", "first round")
	run(clone, "push", "-q", "origin", "HEAD:refs/heads/claude/x")
	h := newHub(nil, "")
	a := wallSession(t, h, Meta{Title: "up", Cwd: clone, Cloud: &CloudRef{Kind: "claude", ID: "s1", Want: "claude/x", Branch: "claude/x", Done: true}})
	h.cloudFollowedUp(a, "and the tests too")
	h.checkCloud(a)
	if n := pushNotes(a); n != 0 {
		t.Fatalf("the first round's branch was taken as the follow up's push (%d notes)", n)
	}
	run(clone, "commit", "-q", "--allow-empty", "-m", "second round")
	run(clone, "push", "-q", "origin", "HEAD:refs/heads/claude/x")
	h.checkCloud(a)
	h.checkCloud(a)
	if n := pushNotes(a); n != 1 {
		t.Fatalf("the follow up's push was noted %d times", n)
	}
}

func pushNotes(a *Agent) int {
	n := 0
	for _, e := range a.Snapshot().Entries {
		if e.Kind == EntryNote && strings.Contains(e.Text, "pushed branch") {
			n++
		}
	}
	return n
}

func TestACodexTaskNoLongerListedStopsCountingAsAtWork(t *testing.T) {
	bin := filepath.Join(t.TempDir(), "codex")
	_ = os.WriteFile(bin, []byte("#!/bin/sh\necho '{\"tasks\":[]}'\n"), 0o755)
	h := newHub(map[string]string{"codex": bin}, "")
	h.UpdateSettings(func(s *Settings) { s.Cloud.CodexEnv = "env1" })
	fresh := wallSession(t, h, Meta{Title: "fresh", Provider: "codex", Cwd: t.TempDir(), Cloud: &CloudRef{Kind: "codex", ID: "t-new", Sent: time.Now()}})
	old := wallSession(t, h, Meta{Title: "old", Provider: "codex", Cwd: t.TempDir(), Cloud: &CloudRef{Kind: "codex", ID: "t-old", Sent: time.Now().Add(-2 * time.Hour)}})
	h.checkCloud(fresh)
	h.checkCloud(old)
	if fresh.Snapshot().Meta.Cloud.Done {
		t.Fatal("a task just handed off and not yet listed was taken as finished")
	}
	if !old.Snapshot().Meta.Cloud.Done {
		t.Fatal("a task that fell off the list still counts as at work")
	}
}

func TestACloudHandOffWithAnUnknownAccountIsRefused(t *testing.T) {
	_, m, known := guardHub(t)
	_, err := m.call("start_session", map[string]any{"title": "Marvin", "host": cloudHost, "agent": "codex", "account": "wrok", "folder": known, "prompt": "Ask Deep Thought"})
	if err == nil || !strings.Contains(err.Error(), "no account named") {
		t.Fatalf("a cloud hand off under an account that does not exist: %v", err)
	}
}

func TestAFollowUpWhoseBranchCouldNotBeReadWaitsForABaseline(t *testing.T) {
	dir := t.TempDir()
	origin, clone := filepath.Join(dir, "origin.git"), filepath.Join(dir, "clone")
	run := func(d string, args ...string) {
		t.Helper()
		if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: d, Argv: append([]string{"git", "-c", "user.email=t@t", "-c", "user.name=t"}, args...)}); err != nil {
			t.Fatal(args, err)
		}
	}
	run(dir, "init", "-q", "--bare", "-b", "main", origin)
	run(dir, "clone", "-q", origin, clone)
	run(clone, "commit", "-q", "--allow-empty", "-m", "first round")
	run(clone, "push", "-q", "origin", "HEAD:refs/heads/claude/x")
	h := newHub(nil, "")
	a := wallSession(t, h, Meta{Title: "up", Cwd: clone, Cloud: &CloudRef{Kind: "claude", ID: "s1", Want: "claude/x", Branch: "claude/x", Done: true}})
	run(clone, "remote", "set-url", "origin", filepath.Join(dir, "missing.git"))
	h.cloudFollowedUp(a, "and the tests too")
	run(clone, "remote", "set-url", "origin", origin)
	h.checkCloud(a)
	if n := pushNotes(a); n != 0 {
		t.Fatalf("the first round's branch was taken as the follow up's push (%d notes)", n)
	}
	run(clone, "commit", "-q", "--allow-empty", "-m", "second round")
	run(clone, "push", "-q", "origin", "HEAD:refs/heads/claude/x")
	h.checkCloud(a)
	if n := pushNotes(a); n != 1 {
		t.Fatalf("the follow up's push was noted %d times", n)
	}
}

func TestTheCloudApprovalIsPerRepoNotPerFolder(t *testing.T) {
	dir := t.TempDir()
	wt := filepath.Join(t.TempDir(), "wt")
	if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: dir, Argv: []string{"sh", "-c",
		`git init -q -b main && git -c user.email=t@t -c user.name=t commit -q --allow-empty -m init && git worktree add -q -b side "$0"`, wt}}); err != nil {
		t.Fatal(err)
	}
	sub := filepath.Join(dir, "pkg", "inner")
	_ = os.MkdirAll(sub, 0o755)
	if cloudApprovalKey("codex", sub) != cloudApprovalKey("codex", dir) {
		t.Fatal("a folder inside an approved repo needs its own approval")
	}
	if cloudApprovalKey("codex", wt) != cloudApprovalKey("codex", dir) {
		t.Fatal("a worktree of an approved repo needs its own approval")
	}
}

func TestAHandOffFromARepoTheCloudIsNotSetUpForIsRefused(t *testing.T) {
	dir := t.TempDir()
	if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: dir, Argv: []string{"sh", "-c",
		`git init -q -b main && git remote add origin git@github.com:acme/other.git`}}); err != nil {
		t.Fatal(err)
	}
	h := newHub(nil, "")
	h.UpdateSettings(func(s *Settings) {
		s.Cloud.CodexEnv, s.Cloud.CodexRepos = "env_1", []string{"https://github.com/acme/app"}
	})
	if _, err := h.StartCloud(Meta{Title: "wrong repo", Cwd: dir, Provider: "codex"}, "do it"); err == nil || !strings.Contains(err.Error(), "acme/other") {
		t.Fatalf("a hand off from a repo the environment is not set up for: %v", err)
	}
	if sameRemote("git@github.com:acme/other.git", "https://x:tok@github.com/acme/other.git") == false {
		t.Fatal("the ssh and https forms of one repo do not match")
	}
}

func fakeCloudCodex(t *testing.T, listFailsAfter bool) (bin, tasks string) {
	dir := t.TempDir()
	tasks = filepath.Join(dir, "tasks")
	fail := ""
	if listFailsAfter {
		fail = `[ -s "$tasks" ] && { echo "network down" >&2; exit 1; };`
	}
	script := `#!/bin/sh
tasks='` + tasks + `'
case "$1 $2" in
"cloud list") ` + fail + ` printf '{"tasks":[' ; sep=''; while IFS='|' read -r id title; do printf '%s{"id":"%s","url":"https://x/%s","title":"%s","status":"pending"}' "$sep" "$id" "$id" "$title"; sep=','; done < "$tasks" 2>/dev/null; printf ']}\n' ;;
"cloud exec") for last in "$@"; do :; done; echo "task_1|$last" >> "$tasks" ;;
esac
`
	bin = filepath.Join(dir, "codex")
	if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	return bin, tasks
}

func codexRepo(t *testing.T) string {
	dir := t.TempDir()
	if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: dir, Argv: []string{"sh", "-c",
		`git init -q && git remote add origin https://github.com/acme/app.git`}}); err != nil {
		t.Fatal(err)
	}
	return dir
}

func TestACloudHandOffThatStartedAlwaysGetsItsTile(t *testing.T) {
	t.Run("a repo policy that refuses the mode", func(t *testing.T) {
		bin, _ := fakeCloudCodex(t, false)
		dir := codexRepo(t)
		_ = os.WriteFile(filepath.Join(dir, policyFile), []byte(`{"allowedModes":["plan"]}`), 0o644)
		h := newHub(map[string]string{"codex": bin}, "")
		h.UpdateSettings(func(s *Settings) {
			s.Cloud.CodexEnv, s.Cloud.CodexRepos = "env_1", []string{"https://github.com/acme/app"}
		})
		a, err := h.StartCloud(Meta{Provider: "codex", Cwd: dir, Mode: "default"}, "do it")
		if err != nil || a == nil {
			t.Fatalf("the task started but the hand off failed: %v", err)
		}
	})
	t.Run("a task list that fails after the task is sent", func(t *testing.T) {
		bin, tasks := fakeCloudCodex(t, true)
		dir := codexRepo(t)
		h := newHub(map[string]string{"codex": bin}, "")
		h.UpdateSettings(func(s *Settings) {
			s.Cloud.CodexEnv, s.Cloud.CodexRepos = "env_1", []string{"https://github.com/acme/app"}
		})
		a, err := h.StartCloud(Meta{Provider: "codex", Cwd: dir}, "do it")
		if b, _ := os.ReadFile(tasks); len(b) == 0 {
			t.Fatal("no task was sent")
		}
		if err != nil || a == nil {
			t.Fatalf("the task started but the hand off failed: %v", err)
		}
	})
}

func TestClaudeCloudReadsTheNewSessionFromItsTerminal(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("the fake claude is a sh script")
	}
	dir := t.TempDir()
	args := filepath.Join(dir, "args")
	fake := filepath.Join(dir, "claude")
	script := "#!/bin/sh\n[ -t 0 ] || { echo 'Error: --cloud requires an interactive terminal.'; exit 1; }\n" +
		"printf '%s\\n' \"$@\" > " + args + "\n" +
		"printf '\\033[1mCreated cloud session: Fix\\033[0m\\r\\nResume with: claude --teleport session_01Ab\\r\\nView: https://claude.ai/code/session_01Ab?from=cli&m=0\\r\\n'\n" +
		"cat >/dev/null\n"
	if err := os.WriteFile(fake, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	id, err := claudeCloud(context.Background(), fake, dir, nil, "main", "fix the bug\n\nPush your work to the branch claude/x.")
	if err != nil || id != "session_01Ab" {
		t.Fatalf("session %q %v", id, err)
	}
	for deadline := time.Now().Add(5 * time.Second); ; time.Sleep(20 * time.Millisecond) {
		if b, _ := os.ReadFile(args); string(b) == "--ref\nmain\n--cloud\nfix the bug\n\nPush your work to the branch claude/x.\n" {
			break
		} else if time.Now().After(deadline) {
			t.Fatalf("claude ran with %q", b)
		}
	}
	fail := filepath.Join(dir, "failing")
	_ = os.WriteFile(fail, []byte("#!/bin/sh\necho 'Not logged in'\n"), 0o755)
	if _, err := claudeCloud(context.Background(), fail, dir, nil, "main", "x"); err == nil || !strings.Contains(err.Error(), "Not logged in") {
		t.Fatalf("a claude that made no session: %v", err)
	}
}
