package main

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	caution "github.com/nullentropy/caution"
)

func TestRemovingAGoalTakesItsSessionsOffAndForgetsItsDoneState(t *testing.T) {
	path := filepath.Join(settledDir(t), "state.json")
	h := newHub(map[string]string{}, path)
	arthur := wallSession(t, h, Meta{Title: "Arthur", Cwd: t.TempDir(), Goal: "Find the Question", Parent: "dispatcher"})
	ford := wallSession(t, h, Meta{Title: "Ford", Cwd: t.TempDir(), Goal: "Find the Question"})
	zaphod := wallSession(t, h, Meta{Title: "Zaphod", Cwd: t.TempDir(), Goal: "Steal the Heart of Gold"})
	h.SetGoalDone("Find the Question", true, false)
	h.Dispatcher.State = Working

	if n := h.RemoveGoal("Find the Question", true, true); n != 2 {
		t.Fatalf("removed %d sessions", n)
	}
	if onWall(h, arthur) || onWall(h, ford) || !onWall(h, zaphod) {
		t.Fatal("removing the goal left its sessions or took another goal's")
	}
	if h.GoalDone("Find the Question") {
		t.Fatal("the removed goal is still done")
	}
	if b := read(t, path); strings.Contains(b, "Find the Question") || !strings.Contains(b, zaphod.Meta.ID) {
		t.Fatalf("saved state after removing the goal: %s", b)
	}
	if len(h.reports) != 1 || !strings.Contains(h.reports[0], "Find the Question: the user removed the goal") {
		t.Fatalf("dispatcher reports: %q", h.reports)
	}
	if h.RemoveGoal("", true, true) != 0 || !onWall(h, zaphod) {
		t.Fatal("an empty goal name removed something")
	}
}

func TestRemovingAGoalDropsCleanWorktreesAndKeepsOrDeletesOnesWithWork(t *testing.T) {
	dir := testRepo(t)
	home := t.TempDir()
	h := newHub(map[string]string{}, filepath.Join(settledDir(t), "state.json"))
	session := func(title, goal string) Meta {
		cwd, branch, err := addWorktree("", dir, home, title)
		if err != nil {
			t.Fatal(err)
		}
		return wallSession(t, h, Meta{Title: title, Cwd: cwd, Repo: repoRoot("", dir), Worktree: cwd, WorkBranch: branch, Goal: goal}).Meta
	}
	gone := func(m Meta) bool {
		_, err := os.Stat(m.Cwd)
		out, _ := git(dir, nil, "branch", "--list", m.WorkBranch)
		return os.IsNotExist(err) && out == ""
	}

	clean := session("heart-of-gold", "Improbability")
	dirty := session("vogon-poetry", "Improbability")
	os.WriteFile(filepath.Join(dirty.Cwd, "towel.txt"), []byte("mine"), 0o644)
	if left := h.goalLeftovers("Improbability"); len(left) != 1 || !strings.Contains(left[0], "vogon-poetry") {
		t.Fatalf("leftovers: %q", left)
	}
	h.RemoveGoal("Improbability", true, true)
	if len(h.Agents()) != 0 {
		t.Fatal("sessions are still on the wall")
	}
	if !gone(clean) || gone(dirty) || read(t, filepath.Join(dirty.Cwd, "towel.txt")) != "mine" {
		t.Fatal("keep worktrees did not drop the clean one and keep the one with work")
	}

	thrown := session("babel-fish", "Pan Galactic")
	os.WriteFile(filepath.Join(thrown.Cwd, "towel.txt"), []byte("mine"), 0o644)
	h.RemoveGoal("Pan Galactic", false, true)
	if !gone(thrown) {
		t.Fatal("delete worktrees kept the worktree with work")
	}
}

func TestTheDispatcherRemovesAGoalOrRefusesAllOfIt(t *testing.T) {
	dir := testRepo(t)
	h := newHub(map[string]string{}, filepath.Join(settledDir(t), "state.json"))
	m := &mcpServer{hub: h}
	cwd, branch, err := addWorktree("", dir, settledDir(t), "slartibartfast")
	if err != nil {
		t.Fatal(err)
	}
	fjords := wallSession(t, h, Meta{Title: "Slartibartfast", Cwd: cwd, Repo: repoRoot("", dir), Worktree: cwd, WorkBranch: branch, Goal: "Build Earth"})
	trillian := wallSession(t, h, Meta{Title: "Trillian", Cwd: t.TempDir(), Goal: "Build Earth"})
	trillian.State = Working
	os.WriteFile(filepath.Join(cwd, "fjords.txt"), []byte("Norway"), 0o644)

	if _, err := m.call("remove_goal", map[string]any{"goal": "Magrathea"}); err == nil || !strings.Contains(err.Error(), "no session has the goal") {
		t.Fatalf("unknown goal: %v", err)
	}
	if _, err := m.call("remove_goal", map[string]any{"goal": ""}); err == nil {
		t.Fatal("an empty goal was accepted")
	}
	_, err = m.call("remove_goal", map[string]any{"goal": "Build Earth"})
	if err == nil || !strings.Contains(err.Error(), "Slartibartfast's worktree") || !strings.Contains(err.Error(), "1 uncommitted change") {
		t.Fatalf("goal with work: %v", err)
	}
	if !onWall(h, fjords) || !onWall(h, trillian) || trillian.Snapshot().State != Working {
		t.Fatal("refusing the goal changed something")
	}

	os.Remove(filepath.Join(cwd, "fjords.txt"))
	out, err := m.call("remove_goal", map[string]any{"goal": "Build Earth"})
	if err != nil || out != "Removed Build Earth and its 2 sessions." {
		t.Fatalf("remove_goal: %q %v", out, err)
	}
	if len(h.Agents()) != 0 {
		t.Fatal("the goal's sessions are still on the wall")
	}
	if _, err := os.Stat(cwd); !os.IsNotExist(err) {
		t.Fatal("the clean worktree is still there")
	}
	if len(h.reports) != 0 {
		t.Fatalf("the dispatcher was told about its own removal: %q", h.reports)
	}
}

func TestDoneGoalsSortNewestFirstWithUntimedGoalsByActivityAndUnknownLast(t *testing.T) {
	now := time.Now()
	h := newHub(map[string]string{}, "")
	v := &View{hub: h, tiles: map[*Agent]*tile{}, body: caution.Panel()}
	v.buildWall()
	session := func(goal string, active time.Time) {
		a := wallSession(t, h, Meta{Title: goal, Cwd: t.TempDir(), Goal: goal, Created: active})
		v.addTile(a)
	}
	session("Build Earth", now.Add(-48*time.Hour))
	session("Find the Question", now.Add(-30*24*time.Hour))
	session("Rescue the Mice", now.Add(-time.Hour))
	session("Calm Marvin", time.Time{})
	session("Escape the Vogons", time.Time{})
	session("Visit Milliways", now.Add(-10*24*time.Hour))
	h.doneGoals["Build Earth"] = now.Add(-3 * time.Hour)
	h.doneGoals["Find the Question"] = now.Add(-20 * 24 * time.Hour)
	h.doneGoals["Rescue the Mice"] = time.Time{}
	h.doneGoals["Calm Marvin"] = time.Time{}
	h.doneGoals["Escape the Vogons"] = time.Time{}
	h.doneGoals["Visit Milliways"] = time.Time{}

	var got []string
	for _, g := range v.doneGoals() {
		got = append(got, g.name)
	}
	want := []string{"Rescue the Mice", "Build Earth", "Visit Milliways", "Find the Question", "Calm Marvin", "Escape the Vogons"}
	if fmt.Sprint(got) != fmt.Sprint(want) {
		t.Fatalf("order %q, want %q", got, want)
	}
}

func TestReopeningAGoalClearsWhenItWasDoneAndMarkingItAgainSetsANewTime(t *testing.T) {
	path := filepath.Join(settledDir(t), "state.json")
	h := newHub(map[string]string{}, path)
	wallSession(t, h, Meta{Title: "Arthur", Cwd: t.TempDir(), Goal: "Find the Question"})

	before := time.Now()
	h.SetGoalDone("Find the Question", true, false)
	first := h.GoalDoneAt("Find the Question")
	if first.Before(before) {
		t.Fatalf("done at %v, before it was marked done", first)
	}
	if h.SetGoalDone("Find the Question", true, false) || !h.GoalDoneAt("Find the Question").Equal(first) {
		t.Fatal("marking a done goal done again changed its time")
	}
	if at := newHub(map[string]string{}, path).GoalDoneAt("Find the Question"); !at.Equal(first) {
		t.Fatalf("after a restart done at %v, want %v", at, first)
	}

	h.SetGoalDone("Find the Question", false, false)
	if !h.GoalDoneAt("Find the Question").IsZero() || strings.Contains(read(t, path), "doneAt") {
		t.Fatalf("reopening kept the done time: %s", read(t, path))
	}
	h.SetGoalDone("Find the Question", true, false)
	if !h.GoalDoneAt("Find the Question").After(first) {
		t.Fatal("marking it done again did not set a new time")
	}
}

func TestDoneTimesReadAsAgoForAWeekThenAsADate(t *testing.T) {
	now := time.Date(2026, 11, 28, 15, 0, 0, 0, time.Local)
	for at, want := range map[time.Time]string{
		now.Add(-20 * time.Second):     "just now",
		now.Add(-5 * time.Minute):      "5m ago",
		now.Add(-2 * time.Hour):        "2h ago",
		now.Add(-6 * 24 * time.Hour):   "6d ago",
		now.Add(-8 * 24 * time.Hour):   "Fri Nov 20",
		now.Add(-400 * 24 * time.Hour): "Oct 24, 2025",
		{}:                             "",
	} {
		if got := agoLabel(at, now); got != want {
			t.Errorf("%v: %q, want %q", at, got, want)
		}
	}
}

func TestChipsWrapWhenTheNextOneDoesNotFit(t *testing.T) {
	got := wrapChips([]float64{100, 100, 100, 250, 40}, 320, 8)
	want := [][2]int{{0, 3}, {3, 5}}
	if fmt.Sprint(got) != fmt.Sprint(want) {
		t.Fatalf("rows %v, want %v", got, want)
	}
	if got := wrapChips([]float64{500}, 320, 8); fmt.Sprint(got) != "[[0 1]]" {
		t.Fatalf("an oversized chip: %v", got)
	}
}

func TestTheDispatcherCannotRemoveAGoalWithASessionOnAnUnreachableHost(t *testing.T) {
	h := newHub(nil, "")
	m := &mcpServer{hub: h}
	wallSession(t, h, Meta{Title: "Far", Cwd: "/srv/app", Host: "gone-box", Goal: "Away"})
	if _, err := m.call("remove_goal", map[string]any{"goal": "Away"}); err == nil || !strings.Contains(err.Error(), "unreachable") {
		t.Fatalf("remove_goal with a session on an unreachable host: %v", err)
	}
	if len(h.goalSessions("Away")) != 1 {
		t.Fatal("the session was removed")
	}
}
