package main

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func guardHub(t *testing.T) (*Hub, *mcpServer, string) {
	t.Helper()
	h, _ := fakeAgentHub(t, "claude")
	known := t.TempDir()
	h.settings.LastCwd = known
	t.Cleanup(func() {
		for _, a := range h.Agents() {
			a.Stop()
		}
	})
	return h, &mcpServer{hub: h}, known
}

func startAsync(m *mcpServer, ctx context.Context, args map[string]any) chan error {
	done := make(chan error, 1)
	go func() {
		_, err := m.callCtx(ctx, "start_session", args)
		done <- err
	}()
	return done
}

func dispatcherAsks(t *testing.T, h *Hub) *Pending {
	t.Helper()
	start := func(s Snapshot) *Pending {
		for _, p := range s.Pending {
			if p.Tool == "start_session" {
				return p
			}
		}
		return nil
	}
	return start(waitFor(t, h.Dispatcher, "the dispatcher to ask the user", func(s Snapshot) bool { return start(s) != nil && s.State == NeedsYou }))
}

func TestStartSessionRefusesBypassAndUnknownModes(t *testing.T) {
	h, m, known := guardHub(t)
	for mode, want := range map[string]string{
		"bypassPermissions": "bypassPermissions",
		"yolo":              "default, acceptEdits, auto or plan",
		"dontAsk":           "default, acceptEdits, auto or plan",
	} {
		_, err := m.call("start_session", map[string]any{"title": "Marvin", "folder": known, "prompt": "Don't panic", "permission_mode": mode})
		if err == nil || !strings.Contains(err.Error(), want) {
			t.Errorf("permission_mode %s: %v, want a refusal containing %q", mode, err, want)
		}
	}
	if len(h.Agents()) != 0 || len(h.Dispatcher.Snapshot().Pending) != 0 {
		t.Fatal("a refused mode started a session or asked the user")
	}
}

func TestStartSessionInAKnownFolderAtTheDefaultModeStartsWithoutAsking(t *testing.T) {
	h, m, known := guardHub(t)
	sub := filepath.Join(known, "magrathea")
	os.Mkdir(sub, 0o755)
	for _, mode := range []string{"", "default", "plan"} {
		if _, err := m.call("start_session", map[string]any{"title": "Marvin", "folder": sub, "prompt": "Build a planet", "permission_mode": mode}); err != nil {
			t.Fatalf("mode %q: %v", mode, err)
		}
	}
	if n := len(h.Agents()); n != 3 {
		t.Fatalf("%d sessions started, want 3", n)
	}
}

func TestStartSessionAboveTheUsersDefaultWaitsForTheUser(t *testing.T) {
	h, m, known := guardHub(t)
	done := startAsync(m, context.Background(), map[string]any{"folder": known, "prompt": "Fix the towel rack", "title": "Arthur", "permission_mode": "acceptEdits"})
	p := dispatcherAsks(t, h)
	if !strings.Contains(p.Summary, "acceptEdits") || !strings.Contains(p.Summary, known) {
		t.Fatalf("the prompt says %q, want the mode and folder", p.Summary)
	}
	if len(h.Agents()) != 0 {
		t.Fatal("the session started before the user answered")
	}
	h.Dispatcher.Answer(p.ReqID, true, false, nil)
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	a, err := m.find("Arthur")
	if err != nil {
		t.Fatal(err)
	}
	if mode := a.Snapshot().Meta.Mode; mode != "acceptEdits" {
		t.Fatalf("started in %s, want acceptEdits", mode)
	}
	if s := h.Dispatcher.Snapshot(); len(s.Pending) != 0 {
		t.Fatal("the prompt is still on the dispatcher")
	}
}

func TestStartSessionAutoIsAboveAcceptEdits(t *testing.T) {
	h, m, known := guardHub(t)
	h.settings.Mode = "acceptEdits"
	if _, err := m.call("start_session", map[string]any{"title": "Marvin", "folder": known, "prompt": "Make tea", "permission_mode": "acceptEdits"}); err != nil {
		t.Fatal(err)
	}
	done := startAsync(m, context.Background(), map[string]any{"title": "Marvin", "folder": known, "prompt": "Make tea", "permission_mode": "auto"})
	h.Dispatcher.Answer(dispatcherAsks(t, h).ReqID, false, false, nil)
	if err := <-done; err == nil || !strings.Contains(err.Error(), "declined") {
		t.Fatalf("a declined start returned %v", err)
	}
	if n := len(h.Agents()); n != 1 {
		t.Fatalf("%d sessions, want only the first", n)
	}
}

func TestStartSessionOutsideKnownReposWaitsForTheUser(t *testing.T) {
	h, m, _ := guardHub(t)
	vogon := t.TempDir()
	done := startAsync(m, context.Background(), map[string]any{"title": "Marvin", "folder": vogon, "prompt": "Read the poetry"})
	p := dispatcherAsks(t, h)
	if !strings.Contains(p.Summary, vogon) || !strings.Contains(p.Summary, "outside") {
		t.Fatalf("the prompt says %q, want the folder and that it is outside known repos", p.Summary)
	}
	h.Dispatcher.Answer(p.ReqID, false, false, nil)
	if err := <-done; err == nil {
		t.Fatal("a declined folder started")
	}
	if len(h.Agents()) != 0 {
		t.Fatal("a declined folder started a session")
	}
}

func TestAFolderUnderASessionOnTheWallIsKnown(t *testing.T) {
	h, m, _ := guardHub(t)
	repo := t.TempDir()
	if _, err := h.New(Meta{Title: "Trillian", Cwd: repo, Mode: "default"}, false); err != nil {
		t.Fatal(err)
	}
	sub := filepath.Join(repo, "heart-of-gold")
	os.Mkdir(sub, 0o755)
	if _, err := m.call("start_session", map[string]any{"title": "Marvin", "folder": sub, "prompt": "Steal the ship"}); err != nil {
		t.Fatal(err)
	}
}

func TestAUserDefaultOfBypassStillAsks(t *testing.T) {
	h, m, known := guardHub(t)
	h.settings.Mode = "bypassPermissions"
	done := startAsync(m, context.Background(), map[string]any{"folder": known, "prompt": "Engage the improbability drive", "title": "Zaphod"})
	p := dispatcherAsks(t, h)
	if !strings.Contains(p.Summary, "bypassPermissions") {
		t.Fatalf("the prompt says %q, want bypassPermissions named", p.Summary)
	}
	h.Dispatcher.Answer(p.ReqID, true, false, nil)
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	a, _ := m.find("Zaphod")
	if mode := a.Snapshot().Meta.Mode; mode != "bypassPermissions" {
		t.Fatalf("started in %s", mode)
	}
}

func TestACancelledStartTakesItsPromptBack(t *testing.T) {
	h, m, _ := guardHub(t)
	ctx, cancel := context.WithCancel(context.Background())
	done := startAsync(m, ctx, map[string]any{"title": "Marvin", "folder": t.TempDir(), "prompt": "Wait for Godot"})
	dispatcherAsks(t, h)
	cancel()
	select {
	case err := <-done:
		if err == nil {
			t.Fatal("a cancelled start reported success")
		}
	case <-time.After(5 * time.Second):
		t.Fatal("the start did not return after the call was cancelled")
	}
	waitFor(t, h.Dispatcher, "the prompt to go", func(s Snapshot) bool { return len(s.Pending) == 0 && s.State != NeedsYou })
	if len(h.Agents()) != 0 {
		t.Fatal("a cancelled start made a session")
	}
}

func TestStartSessionWithoutAnAbsoluteFolderIsRefusedBeforeAskingTheUser(t *testing.T) {
	h, m, known := guardHub(t)
	for name, args := range map[string]map[string]any{
		"cwd instead of folder": {"title": "Marvin", "cwd": known, "prompt": "Find the Heart of Gold", "permission_mode": "auto"},
		"relative folder":       {"title": "Marvin", "folder": ".", "prompt": "Find the Heart of Gold", "permission_mode": "auto"},
		"cloud without folder":  {"title": "Marvin", "host": cloudHost, "cwd": known, "prompt": "Find the Heart of Gold"},
	} {
		ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
		_, err := m.callCtx(ctx, "start_session", args)
		cancel()
		if err == nil || !strings.Contains(err.Error(), "folder") {
			t.Errorf("%s: %v, want a refusal naming folder", name, err)
		}
	}
	if len(h.Agents()) != 0 {
		t.Fatal("a start without an absolute folder started a session")
	}
}

func TestKnownFolder(t *testing.T) {
	repo, approved, other := t.TempDir(), t.TempDir(), t.TempDir()
	h := &Hub{Dispatcher: &Agent{}, archived: []*Agent{{Meta: Meta{Repo: repo}}}}
	if !h.knownFolder("", filepath.Join(repo, "sub")) {
		t.Fatal("a folder in an archived session's repo is not known")
	}
	h.rememberFolder("", approved)
	if !h.knownFolder("", approved) {
		t.Fatal("a remembered folder is not known")
	}
	if h.knownFolder("vm", approved) {
		t.Fatal("a folder remembered locally is known on another host")
	}
	if h.knownFolder("", other) {
		t.Fatal("an unrelated folder is known")
	}
}
