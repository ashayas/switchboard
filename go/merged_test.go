package main

import (
	"os"
	"path/filepath"
	"slices"
	"testing"
)

func TestASquashMergedWorktreeBranchReadsAsMerged(t *testing.T) {
	dir := testRepo(t)
	cwd, branch, err := addWorktree("", dir, settledDir(t), "Trillian")
	if err != nil {
		t.Fatal(err)
	}
	h := newHub(nil, "")
	a := wallSession(t, h, Meta{Title: "Trillian", Cwd: cwd, Repo: repoRoot("", dir), Worktree: cwd, WorkBranch: branch, Mode: "default"})
	a.drv = &stubDriver{}
	m := &mcpServer{hub: h}

	a.Send("Plot a course")
	sessionWrites(t, a, cwd, map[string]string{"course.txt": "Magrathea", "heading.txt": "Galactic north"})
	endTurn(a)
	waitFor(t, a, "edits recorded", func(s Snapshot) bool { return len(s.Meta.Touched) == 2 })
	commitAll(t, cwd, "course.txt")
	commitAll(t, cwd, "heading.txt")

	os.WriteFile(filepath.Join(dir, "course.txt"), []byte("Magrathea"), 0o644)
	os.WriteFile(filepath.Join(dir, "heading.txt"), []byte("Galactic north"), 0o644)
	commitAll(t, dir, "course.txt", "heading.txt")

	if left, err := worktreeLeftovers(a.Snapshot().Meta); err != nil || left != "" {
		t.Fatalf("a squash-merged branch has leftovers %q %v", left, err)
	}
	if w := sessionChanges(t, m, "Trillian"); !w.Merged {
		t.Fatalf("after a squash merge session_changes = %+v", w)
	}

	os.WriteFile(filepath.Join(cwd, "heading.txt"), []byte("Galactic south"), 0o644)
	commitAll(t, cwd, "heading.txt")
	if w := sessionChanges(t, m, "Trillian"); w.Merged {
		t.Fatalf("a commit after the squash merge reads as merged: %+v", w)
	}
}

func TestShellEditsInTheMainCheckoutCountUnlessAnotherSessionTouchedThem(t *testing.T) {
	dir := testRepo(t)
	h := newHub(nil, "")
	a, err := h.New(Meta{Title: "Deep Thought", Cwd: dir, Mode: "default"}, false)
	if err != nil {
		t.Fatal(err)
	}
	a.drv = &stubDriver{}
	wallSession(t, h, Meta{Title: "Ford", Cwd: dir, Repo: repoRoot("", dir), Touched: map[string]string{"ford.txt": "x"}})
	m := &mcpServer{hub: h}

	a.Send("Compute the Answer")
	os.WriteFile(filepath.Join(dir, "answer.txt"), []byte("42"), 0o644)
	os.WriteFile(filepath.Join(dir, "ford.txt"), []byte("Ford's own"), 0o644)
	endTurn(a)

	w := sessionChanges(t, m, "Deep Thought")
	if want := []workFile{{"answer.txt", "uncommitted"}}; !slices.Equal(w.Files, want) || w.Merged {
		t.Fatalf("session_changes = %+v, want %+v and not merged", w, want)
	}
	commitAll(t, dir, "answer.txt")
	if w = sessionChanges(t, m, "Deep Thought"); !w.Merged {
		t.Fatalf("after the shell edit was committed session_changes = %+v", w)
	}
}
