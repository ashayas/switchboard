package main

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func settledDir(t *testing.T) string {
	t.Helper()
	dir, err := os.MkdirTemp("", "sbtest-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		for i := 0; i < 50 && os.RemoveAll(dir) != nil; i++ {
			time.Sleep(100 * time.Millisecond)
		}
		time.Sleep(200 * time.Millisecond)
		_ = os.RemoveAll(dir)
	})
	return dir
}

func testRepo(t *testing.T) string {
	t.Helper()
	dir := settledDir(t)
	run := func(args ...string) {
		if _, err := git(dir, []string{"GIT_AUTHOR_NAME=Arthur Dent", "GIT_AUTHOR_EMAIL=arthur@example.example",
			"GIT_COMMITTER_NAME=Arthur Dent", "GIT_COMMITTER_EMAIL=arthur@example.example"}, args...); err != nil {
			t.Fatal(err)
		}
	}
	run("init", "-q", "-b", "main")
	os.MkdirAll(filepath.Join(dir, "magrathea"), 0o755)
	os.WriteFile(filepath.Join(dir, "magrathea", "a.txt"), []byte("one"), 0o644)
	os.WriteFile(filepath.Join(dir, ".gitignore"), []byte("*.log\n"), 0o644)
	run("add", "-A")
	run("commit", "-q", "-m", "Don't Panic")
	return dir
}

func read(t *testing.T, p string) string {
	t.Helper()
	b, err := os.ReadFile(p)
	if err != nil {
		return "<missing>"
	}
	return string(b)
}

func TestRestoringACheckpointPutsTheFilesBackAndLeavesTheBranchAndIndexAlone(t *testing.T) {
	dir := testRepo(t)
	os.WriteFile(filepath.Join(dir, "magrathea", "a.txt"), []byte("staged"), 0o644)
	git(dir, nil, "add", "magrathea/a.txt")
	os.WriteFile(filepath.Join(dir, "magrathea", "a.txt"), []byte("two"), 0o644)
	os.WriteFile(filepath.Join(dir, "towel.txt"), []byte("mine"), 0o644)
	statusBefore, _ := git(dir, nil, "status", "--porcelain")

	sha, err := checkpoint("", filepath.Join(dir, "magrathea"), checkpointRef("s1", 0))
	if err != nil {
		t.Fatal(err)
	}
	os.WriteFile(filepath.Join(dir, "magrathea", "a.txt"), []byte("agent"), 0o644)
	os.WriteFile(filepath.Join(dir, "magrathea", "new.go"), []byte("package magrathea"), 0o644)
	os.Remove(filepath.Join(dir, "towel.txt"))
	os.WriteFile(filepath.Join(dir, "build.log"), []byte("ignored"), 0o644)

	if err := restoreCheckpoint("", dir, sha); err != nil {
		t.Fatal(err)
	}
	if got := read(t, filepath.Join(dir, "magrathea", "a.txt")); got != "two" {
		t.Errorf("a.txt is %q", got)
	}
	if got := read(t, filepath.Join(dir, "towel.txt")); got != "mine" {
		t.Errorf("towel.txt is %q", got)
	}
	if got := read(t, filepath.Join(dir, "magrathea", "new.go")); got != "<missing>" {
		t.Errorf("new.go is still there: %q", got)
	}
	if got := read(t, filepath.Join(dir, "build.log")); got != "ignored" {
		t.Errorf("an ignored file was touched: %q", got)
	}
	if after, _ := git(dir, nil, "status", "--porcelain"); after != statusBefore {
		t.Errorf("status went from %q to %q", statusBefore, after)
	}
	if b, _ := git(dir, nil, "branch", "--show-current"); b != "main" {
		t.Errorf("branch is %q", b)
	}
	dropCheckpoints("", dir, "s1")
	if refs, _ := git(dir, nil, "for-each-ref", "refs/switchboard/"); refs != "" {
		t.Errorf("refs left: %q", refs)
	}
}

func TestAWorktreeKeepsTheSubfolderAndIsRemovedWithItsBranch(t *testing.T) {
	dir := testRepo(t)
	home := t.TempDir()
	cwd, branch, err := addWorktree("", filepath.Join(dir, "magrathea"), home, "find-the-question")
	if err != nil {
		t.Fatal(err)
	}
	if filepath.Base(cwd) != "magrathea" || read(t, filepath.Join(cwd, "a.txt")) != "one" {
		t.Fatalf("cwd %s", cwd)
	}
	if root := repoRoot("", cwd); root != repoRoot("", dir) {
		t.Fatalf("repo of the worktree is %q, want %q", root, repoRoot("", dir))
	}
	m := Meta{Cwd: cwd, Repo: repoRoot("", dir), Worktree: filepath.Dir(cwd), WorkBranch: branch}
	if left, _ := worktreeLeftovers(m); left != "" {
		t.Fatalf("a fresh worktree has leftovers: %s", left)
	}
	os.WriteFile(filepath.Join(cwd, "a.txt"), []byte("changed"), 0o644)
	_, cerr := git(cwd, []string{"GIT_AUTHOR_NAME=Arthur Dent", "GIT_AUTHOR_EMAIL=arthur@example.example",
		"GIT_COMMITTER_NAME=Arthur Dent", "GIT_COMMITTER_EMAIL=arthur@example.example"}, "commit", "-qam", "Mostly harmless")
	if cerr != nil {
		t.Fatal(cerr)
	}
	os.WriteFile(filepath.Join(cwd, "b.txt"), []byte("draft"), 0o644)
	if left, _ := worktreeLeftovers(m); !strings.Contains(left, "1 uncommitted") || !strings.Contains(left, "1 commit not merged") {
		t.Fatalf("leftovers %q", left)
	}
	if err := removeWorktree(m); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(m.Worktree); !os.IsNotExist(err) {
		t.Errorf("worktree still on disk")
	}
	if b, _ := git(dir, nil, "branch", "--list", branch); b != "" {
		t.Errorf("branch %s still there", branch)
	}
}

func TestIgnoredFilesInAWorktreeAreLeftoversAndAreNamed(t *testing.T) {
	dir := testRepo(t)
	if err := os.WriteFile(filepath.Join(dir, ".git", "info", "exclude"), []byte(".env\nbabel-fish/\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	cwd, branch, err := addWorktree("", dir, settledDir(t), "deep-thought")
	if err != nil {
		t.Fatal(err)
	}
	m := Meta{Cwd: cwd, Repo: repoRoot("", dir), Worktree: cwd, WorkBranch: branch}
	os.WriteFile(filepath.Join(cwd, ".env"), []byte("ANSWER=42"), 0o600)
	os.MkdirAll(filepath.Join(cwd, "babel-fish"), 0o755)
	os.WriteFile(filepath.Join(cwd, "babel-fish", "ear.txt"), []byte("translate"), 0o644)
	left, err := worktreeLeftovers(m)
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"2 git-ignored files", ".env", "babel-fish/"} {
		if !strings.Contains(left, want) {
			t.Fatalf("leftovers %q, want %q in it", left, want)
		}
	}
	if strings.Contains(left, "uncommitted") {
		t.Fatalf("ignored files counted as uncommitted: %q", left)
	}
}

func TestSetupGate(t *testing.T) {
	h, record := fakeAgentHub(t, "claude")
	t.Setenv("HOME", settledDir(t))
	repo := testRepo(t)
	gate := filepath.Join(settledDir(t), "gate")
	os.WriteFile(filepath.Join(repo, ".switchboard.json"), []byte(`{"worktree": {"setup": "while [ ! -f '`+gate+`' ]; do sleep 0.05; done; echo boom; exit 1"}}`), 0o644)
	a, err := h.New(Meta{Title: "Ford", Cwd: repo, Mode: "default"}, true)
	if err != nil {
		t.Fatal(err)
	}
	defer a.Stop()
	if s := a.Snapshot(); s.Activity != "Setting up" || s.Meta.Worktree == "" {
		t.Fatalf("a new worktree session shows %q in %q", s.Activity, s.Meta.Worktree)
	}
	a.Send("find a towel")
	a.mu.Lock()
	started, queued := a.p != nil, len(a.queue)
	a.mu.Unlock()
	if started || queued != 1 {
		t.Fatalf("during setup the agent started %v with %d messages queued", started, queued)
	}
	os.WriteFile(gate, nil, 0o644)
	waitFor(t, a, "the setup error", func(s Snapshot) bool {
		for _, e := range s.Entries {
			if e.Kind == EntryError && strings.Contains(e.Text, "boom") {
				return true
			}
		}
		return false
	})
	waitFor(t, a, "the agent to start", func(Snapshot) bool { _, err := os.Stat(record); return err == nil })
	a.mu.Lock()
	note := a.note
	a.mu.Unlock()
	if note != "" {
		t.Fatalf("the setup note was not sent with the first prompt: %q", note)
	}
}
