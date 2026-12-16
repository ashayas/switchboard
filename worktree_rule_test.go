package main

import "testing"

func TestWorktreeRule(t *testing.T) {
	for _, c := range []struct {
		global, repo string
		busy, want   bool
	}{
		{"", "", false, false},
		{"", "", true, true},
		{"always", "", false, true},
		{"never", "", true, false},
		{"always", "never", true, false},
		{"never", "always", false, true},
		{"never", "whenBusy", true, true},
		{"always", "whenBusy", false, false},
	} {
		repo := testRepo(t)
		h := newHub(map[string]string{}, "")
		h.settings.Worktrees = c.global
		if c.repo != "" {
			writePolicy(t, repo, `{"worktree": {"use": "`+c.repo+`"}}`)
		}
		if c.busy {
			wallSession(t, h, Meta{Title: "Ford", Cwd: repo, Repo: repoRoot("", repo)})
		}
		if got, err := h.wantsWorktree("", repo); err != nil || got != c.want {
			t.Errorf("%+v: got %v, %v", c, got, err)
		}
	}
}

func TestWorktreeOutsideRepo(t *testing.T) {
	h := newHub(map[string]string{}, "")
	h.settings.Worktrees = "always"
	if got, err := h.wantsWorktree("", t.TempDir()); got || err != nil {
		t.Fatal(got, err)
	}
}

func TestWorktreeBadRule(t *testing.T) {
	repo := testRepo(t)
	writePolicy(t, repo, `{"worktree": {"use": "sometimes"}}`)
	if _, err := newHub(map[string]string{}, "").wantsWorktree("", repo); err == nil {
		t.Fatal("no error")
	}
}

func TestWorktreeArgWins(t *testing.T) {
	for _, want := range []bool{true, false} {
		h, m, _ := guardHub(t)
		repo := testRepo(t)
		t.Setenv("HOME", t.TempDir())
		h.settings.LastCwd = repo
		h.settings.Worktrees = map[bool]string{true: "never", false: "always"}[want]
		writePolicy(t, repo, `{"maxSessions": 1, "worktree": {"use": "`+h.settings.Worktrees+`"}}`)
		busyOn(t, h, "Ford", repo)
		if _, err := m.call("start_session", map[string]any{"title": "Marvin", "folder": repo, "prompt": "Make tea", "worktree": want}); err != nil {
			t.Fatal(err)
		}
		for _, a := range h.Agents() {
			if s := a.Snapshot(); s.Meta.Title == "Marvin" && (s.Meta.Worktree != "") != want {
				t.Errorf("worktree %v: got %q", want, s.Meta.Worktree)
			}
		}
	}
}
