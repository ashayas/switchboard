package main

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	caution "github.com/nullentropy/caution"
)

func nodeTips(n *caution.Node) []string {
	var out []string
	if s, ok := n.Prop("tip").(string); ok && s != "" {
		out = append(out, s)
	}
	for _, c := range n.Children() {
		out = append(out, nodeTips(c)...)
	}
	return out
}

func hasTip(n *caution.Node, parts ...string) bool {
	return slices.ContainsFunc(nodeTips(n), func(tip string) bool {
		for _, p := range parts {
			if !strings.Contains(tip, p) {
				return false
			}
		}
		return true
	})
}

func TestTwoRunningSessionsTouchingOneFileAreBadgedWithTheFileAndEachOther(t *testing.T) {
	h := newHub(map[string]string{}, "")
	repo := t.TempDir()
	ford := wallSession(t, h, Meta{Title: "Ford", Cwd: repo, Repo: repo, Touched: map[string]string{"guide/earth.md": "a", "towel.txt": "b"}})
	arthur := wallSession(t, h, Meta{Title: "Arthur", Cwd: filepath.Join(t.TempDir(), "wt"), Repo: repo, Worktree: filepath.Join(t.TempDir(), "wt"), Touched: map[string]string{"guide/earth.md": "c"}})
	elsewhere := wallSession(t, h, Meta{Title: "Marvin", Cwd: t.TempDir(), Repo: t.TempDir(), Touched: map[string]string{"guide/earth.md": "d"}})
	ended := wallSession(t, h, Meta{Title: "Agrajag", Cwd: repo, Repo: repo, Touched: map[string]string{"towel.txt": "e"}})
	for _, a := range []*Agent{ford, arthur, elsewhere} {
		a.State = Working
	}
	ended.State = Ended

	if got := h.overlaps(ford); len(got) != 1 || got[0] != (overlap{Path: "guide/earth.md", With: "Arthur"}) {
		t.Fatalf("Ford's overlaps %+v", got)
	}
	if got := h.overlaps(elsewhere); len(got) != 0 {
		t.Fatalf("a session in another repo overlaps %+v", got)
	}
}

func TestTheDispatcherGetsTheCheckoutInABusyRepoOnlyWhenItAsksForIt(t *testing.T) {
	h, m, _ := guardHub(t)
	t.Setenv("HOME", t.TempDir())
	repo := testRepo(t)
	h.settings.LastCwd = repo
	wallSession(t, h, Meta{Title: "Ford", Cwd: repo, Repo: repoRoot("", repo)})

	if _, err := m.call("start_session", map[string]any{"folder": repo, "prompt": "Write the Guide entry", "title": "Arthur", "worktree": false}); err != nil {
		t.Fatal(err)
	}
	if s := h.Agents()[1].Snapshot(); s.Meta.WorkBranch != "" || s.Meta.Cwd != repo {
		t.Fatalf("worktree false in a busy repo runs in %s on branch %s", s.Meta.Cwd, s.Meta.WorkBranch)
	}
	if _, err := m.call("start_session", map[string]any{"folder": repo, "prompt": "Find a towel", "title": "Zaphod"}); err != nil {
		t.Fatal(err)
	}
	if s := h.Agents()[2].Snapshot(); s.Meta.WorkBranch == "" {
		t.Fatalf("with worktree left out, a session in a busy repo runs in %s with no worktree", s.Meta.Cwd)
	}
}

func TestMergeTreeFindsAWorktreeBranchThatConflictsWithItsBase(t *testing.T) {
	repo := testRepo(t)
	cwd, branch, err := addWorktree("", repo, settledDir(t), "improbability")
	if err != nil {
		t.Fatal(err)
	}
	m := Meta{Title: "Zaphod", Cwd: cwd, Repo: repoRoot("", repo), Worktree: cwd, WorkBranch: branch}
	if got, err := mergeConflicts(m); err != nil || len(got) != 0 {
		t.Fatalf("a fresh worktree conflicts: %v %v", got, err)
	}
	os.WriteFile(filepath.Join(cwd, "magrathea", "a.txt"), []byte("infinite"), 0o644)
	commitAll(t, cwd, "magrathea/a.txt")
	os.WriteFile(filepath.Join(repo, "magrathea", "a.txt"), []byte("finite"), 0o644)
	commitAll(t, repo, "magrathea/a.txt")

	got, err := mergeConflicts(m)
	if err != nil || !slices.Equal(got, []string{"magrathea/a.txt"}) {
		t.Fatalf("conflicts %v %v", got, err)
	}
	if w := workOf(Snapshot{Meta: m}, nil); !slices.Equal(w.Conflicts, []string{"magrathea/a.txt"}) {
		t.Fatalf("session_changes conflicts %v", w.Conflicts)
	}

	r := newOpenRig(t, 1, 0)
	a := r.others[0]
	a.hub = r.v.hub
	a.mu.Lock()
	a.Meta.Cwd, a.Meta.Repo, a.Meta.Worktree, a.Meta.WorkBranch = m.Cwd, m.Repo, m.Worktree, m.WorkBranch
	a.mu.Unlock()
	a.refreshBranch()
	if s := a.Snapshot(); !slices.Equal(s.Conflicts, []string{"magrathea/a.txt"}) {
		t.Fatalf("the session's snapshot has conflicts %v", s.Conflicts)
	}
	r.v.agentChanged(a)
	r.settle()
	var shown bool
	r.do(func() { shown = hasTip(r.v.tiles[a].node, "conflict", "magrathea/a.txt") })
	if !shown {
		t.Fatal("the tile does not show the conflict")
	}
}
