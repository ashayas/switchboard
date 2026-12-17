package main

import (
	"path/filepath"
	"strings"
	"testing"
)

func TestArchiveRestore(t *testing.T) {
	path := filepath.Join(settledDir(t), "state.json")
	h := newHub(nil, path)
	a, _ := h.New(Meta{Title: "Arthur", Cwd: t.TempDir(), Mode: "default", Goal: "Tea"}, false)
	h.SetGoalDone("Tea", true, false)
	h.Archive(a)
	if len(h.Agents()) != 0 || len(h.Archived()) != 1 || a.Snapshot().Meta.Archived.IsZero() {
		t.Fatalf("after archive: wall %d, archived %d", len(h.Agents()), len(h.Archived()))
	}

	h2 := newHub(nil, path)
	if len(h2.Agents()) != 0 || len(h2.Archived()) != 1 {
		t.Fatalf("after restart: wall %d, archived %d", len(h2.Agents()), len(h2.Archived()))
	}
	b := h2.Archived()[0]
	if !h2.Restore(b) {
		t.Fatal("restore refused")
	}
	if s := b.Snapshot(); s.State != Ended || !s.Meta.Archived.IsZero() || h2.GoalDone("Tea") {
		t.Fatalf("restored: state %s, archived %v, goal done %v", s.State, s.Meta.Archived, h2.GoalDone("Tea"))
	}

	h3 := newHub(nil, path)
	if len(h3.Agents()) != 1 || len(h3.Archived()) != 0 {
		t.Fatalf("restore did not persist: wall %d, archived %d", len(h3.Agents()), len(h3.Archived()))
	}
}

func TestCleanUpMode(t *testing.T) {
	for _, mode := range []string{"", "remove"} {
		h := newHub(nil, "")
		h.UpdateSettings(func(s *Settings) { s.CleanUp = mode })
		x, _ := h.New(Meta{Title: "x", Cwd: t.TempDir(), Mode: "default", Goal: "G"}, false)
		y, _ := h.New(Meta{Title: "y", Cwd: t.TempDir(), Mode: "default"}, false)
		setState(x, Done)
		setState(y, Done)
		h.cleanWall()
		want := map[string]int{"": 2, "remove": 0}[mode]
		if len(h.Agents()) != 0 || len(h.Archived()) != want {
			t.Errorf("mode %q: wall %d, archived %d, want archived %d", mode, len(h.Agents()), len(h.Archived()), want)
		}
	}
}

func TestArchivedToDispatcher(t *testing.T) {
	h := newHub(nil, "")
	m := &mcpServer{hub: h}
	a, _ := h.New(Meta{Title: "Arthur", Cwd: t.TempDir(), Mode: "default"}, false)
	setState(a, Done)
	if _, err := m.call("archive_session", map[string]any{"session": "Arthur"}); err == nil {
		t.Fatal("archived a Done session")
	}
	setState(a, Ended)
	if _, err := m.call("archive_session", map[string]any{"session": "Arthur"}); err != nil {
		t.Fatal(err)
	}
	if _, err := m.call("send_message", map[string]any{"session": "Arthur", "text": "hi"}); err == nil || !strings.Contains(err.Error(), "restore_session") {
		t.Fatalf("send_message to archived: %v", err)
	}
	if out, err := m.call("read_session", map[string]any{"session": "Arthur"}); err != nil || !strings.Contains(out, "archived") {
		t.Fatalf("read_session: %v %s", err, out)
	}
	out, _ := m.call("list_sessions", nil)
	all, _ := m.call("list_sessions", map[string]any{"include_archived": true})
	if strings.Contains(out, `"title":"Arthur"`) || !strings.Contains(all, `"title":"Arthur"`) {
		t.Fatalf("list_sessions: %s / %s", out, all)
	}
	if _, err := m.call("restore_session", map[string]any{"session": "Arthur"}); err != nil || len(h.Agents()) != 1 {
		t.Fatalf("restore_session: %v", err)
	}
}
