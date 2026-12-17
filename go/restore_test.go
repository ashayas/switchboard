package main

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func setState(a *Agent, st State) {
	a.mu.Lock()
	a.State = st
	a.mu.Unlock()
	a.changed()
}

func byTitle(t *testing.T, h *Hub, title string) *Agent {
	t.Helper()
	for _, a := range h.Agents() {
		if a.Snapshot().Meta.Title == title {
			return a
		}
	}
	t.Fatalf("no session %q after restart", title)
	return nil
}

func TestARestartShowsEachSessionsLastStateAndOnlyAnExplicitStopAsStopped(t *testing.T) {
	t.Setenv("SWITCHBOARD_FAKE", "claude")
	self, _ := os.Executable()
	bins := map[string]string{"claude": self}
	path := filepath.Join(settledDir(t), "state.json")
	h := newHub(bins, path)
	m := &mcpServer{hub: h}

	arthur, _ := h.New(Meta{Title: "Arthur Dent", Cwd: t.TempDir(), Mode: "default"}, false)
	go arthur.Send("make a cup of tea")
	p := waitFor(t, arthur, "waiting on the user", func(s Snapshot) bool { return s.State == NeedsYou }).Pending[0]
	arthur.Answer(p.ReqID, true, false, nil)
	waitFor(t, arthur, "turn end", func(s Snapshot) bool { return s.State == Done })

	trillian, _ := h.New(Meta{Title: "Trillian", Cwd: t.TempDir(), Mode: "default"}, false)
	go trillian.Send("work out the improbability")
	waitFor(t, trillian, "waiting on the user", func(s Snapshot) bool { return s.State == NeedsYou })

	ford, _ := h.New(Meta{Title: "Ford Prefect", Cwd: t.TempDir(), Mode: "default"}, false)
	setState(ford, Working)
	marvin, _ := h.New(Meta{Title: "Marvin", Cwd: t.TempDir(), Mode: "default"}, false)
	setState(marvin, Failed)
	zaphod, _ := h.New(Meta{Title: "Zaphod Beeblebrox", Cwd: t.TempDir(), Mode: "default"}, false)
	setState(zaphod, Done)
	if _, err := m.call("stop_session", map[string]any{"session": "Zaphod Beeblebrox"}); err != nil {
		t.Fatal(err)
	}
	if s := zaphod.Snapshot().State; s != Ended {
		t.Fatalf("a session the dispatcher stopped shows %s, want Stopped", s)
	}

	h.StopAll()
	waitFor(t, arthur, "process gone", func(Snapshot) bool { return !arthur.running() })
	waitFor(t, trillian, "process gone", func(Snapshot) bool { return !trillian.running() })
	h.save()

	h2 := newHub(bins, path)
	for title, want := range map[string]State{
		"Arthur Dent": Done, "Trillian": Done, "Ford Prefect": Interrupted,
		"Marvin": Failed, "Zaphod Beeblebrox": Ended,
	} {
		if got := byTitle(t, h2, title).Snapshot().State; got != want {
			t.Errorf("%s after restart shows %s, want %s", title, got, want)
		}
	}

	out, err := (&mcpServer{hub: h2}).call("list_sessions", nil)
	if err != nil || !strings.Contains(out, `"state":"Interrupted"`) {
		t.Fatalf("list_sessions after restart: %v %s", err, out)
	}
}

func TestASessionSavedByAnOlderBuildComesBackReady(t *testing.T) {
	path := filepath.Join(settledDir(t), "state.json")
	old := `{"settings": {"theme": "Gruvbox"}, "sessions": [{"id": "42424242-0000-4000-8000-000000000042", "title": "Slartibartfast", "cwd": "` + t.TempDir() + `", "mode": "default", "launched": false}]}`
	if err := os.WriteFile(path, []byte(old), 0o644); err != nil {
		t.Fatal(err)
	}
	h := newHub(map[string]string{}, path)
	if s := byTitle(t, h, "Slartibartfast").Snapshot().State; s != Done {
		t.Fatalf("an older build's session shows %s, want Ready", s)
	}
	if got := h.takeInterrupted(); len(got) != 0 {
		t.Fatalf("an older build's session counted as interrupted: %d", len(got))
	}
}

func TestResumingAfterARestartContinuesEachInterruptedSessionAndAsksOnce(t *testing.T) {
	t.Setenv("SWITCHBOARD_FAKE", "claude")
	self, _ := os.Executable()
	bins := map[string]string{"claude": self}
	path := filepath.Join(settledDir(t), "state.json")
	h := newHub(bins, path)
	for _, title := range []string{"Ford Prefect", "Deep Thought"} {
		a, _ := h.New(Meta{Title: title, Cwd: t.TempDir(), Mode: "default"}, false)
		setState(a, Working)
	}
	calm, _ := h.New(Meta{Title: "Arthur Dent", Cwd: t.TempDir(), Mode: "default"}, false)
	setState(calm, Done)
	h.StopAll()
	h.save()

	h2 := newHub(bins, path)
	defer h2.StopAll()
	list := h2.takeInterrupted()
	var names []string
	for _, a := range list {
		names = append(names, a.Snapshot().Meta.Title)
	}
	if strings.Join(names, ",") != "Ford Prefect,Deep Thought" {
		t.Fatalf("interrupted sessions %v, want Ford Prefect and Deep Thought", names)
	}
	if again := h2.takeInterrupted(); len(again) != 0 {
		t.Fatalf("asked a second time about %d sessions", len(again))
	}

	h2.Resume(list)
	for _, a := range list {
		s := waitFor(t, a, "resumed", func(s Snapshot) bool { return s.State == NeedsYou })
		var sent string
		for _, e := range s.Entries {
			if e.Kind == EntryUser {
				sent = e.Text
			}
		}
		if !strings.Contains(sent, "Switchboard restarted") || !strings.Contains(sent, "carry on where you left off") {
			t.Fatalf("%s was sent %q", s.Meta.Title, sent)
		}
	}
	if s := byTitle(t, h2, "Arthur Dent").Snapshot(); s.State != Done || len(s.Entries) != 0 {
		t.Fatalf("a session that was not interrupted was resumed: %s %+v", s.State, s.Entries)
	}
}

func TestTheDispatcherCanMessageAnInterruptedSession(t *testing.T) {
	t.Setenv("SWITCHBOARD_FAKE", "claude")
	self, _ := os.Executable()
	h := newHub(map[string]string{"claude": self}, "")
	defer h.StopAll()
	a := wallSession(t, h, Meta{Title: "Eddie", Cwd: t.TempDir(), Mode: "default"})
	a.State = Interrupted
	if _, err := (&mcpServer{hub: h}).call("send_message", map[string]any{"session": "Eddie", "text": "carry on, shipboard computer"}); err != nil {
		t.Fatal(err)
	}
	waitFor(t, a, "resumed", func(s Snapshot) bool { return s.State == NeedsYou })
}

func tea(t *testing.T, a *Agent) Snapshot {
	t.Helper()
	go a.Send("make a cup of tea")
	p := waitFor(t, a, "waiting on the user", func(s Snapshot) bool { return s.State == NeedsYou }).Pending[0]
	a.Answer(p.ReqID, true, false, nil)
	return waitFor(t, a, "turn end", func(s Snapshot) bool { return s.State == Done })
}

func TestASessionsCostSurvivesARestartAndAResumedProcessAddsOnTop(t *testing.T) {
	t.Setenv("SWITCHBOARD_FAKE", "claude")
	self, _ := os.Executable()
	bins := map[string]string{"claude": self}
	path := filepath.Join(settledDir(t), "state.json")
	h := newHub(bins, path)

	zaphod, _ := h.New(Meta{Title: "Zaphod Beeblebrox", Cwd: t.TempDir(), Mode: "default"}, false)
	if s := tea(t, zaphod); s.Cost != 0.25 {
		t.Fatalf("cost after the first turn %v, want 0.25", s.Cost)
	}
	h.Dispatcher.event(func() bool {
		return claudeApply(h.Dispatcher, nil, map[string]any{"type": "result", "subtype": "success", "total_cost_usd": 0.42})
	})
	h.StopAll()
	waitFor(t, zaphod, "process gone", func(Snapshot) bool { return !zaphod.running() })
	h.save()

	h2 := newHub(bins, path)
	defer h2.StopAll()
	if s := h2.Dispatcher.Snapshot(); s.Cost != 0.42 || s.CostUnknown {
		t.Fatalf("dispatcher cost after restart %v (unknown %v), want 0.42", s.Cost, s.CostUnknown)
	}
	again := byTitle(t, h2, "Zaphod Beeblebrox")
	if s := again.Snapshot(); s.Cost != 0.25 || s.CostUnknown {
		t.Fatalf("cost after restart %v (unknown %v), want 0.25", s.Cost, s.CostUnknown)
	}
	if s := tea(t, again); s.Cost != 0.50 {
		t.Fatalf("cost after a resumed turn %v, want 0.50", s.Cost)
	}
}

func TestASessionSavedWithoutACostShowsNoAmountRatherThanZero(t *testing.T) {
	path := filepath.Join(settledDir(t), "state.json")
	session := func(id, title, provider string, launched bool) string {
		return fmt.Sprintf(`{"id": "%s", "title": "%s", "provider": "%s", "cwd": "%s", "mode": "default", "goal": "Find the Question", "launched": %v}`, id, title, provider, t.TempDir(), launched)
	}
	old := `{"settings": {"theme": "Gruvbox"}, "doneGoals": ["Find the Question"], "dispatcher": ` + session("42424242-0000-4000-8000-000000000001", "Dispatcher", "", true) + `, "sessions": [` +
		session("42424242-0000-4000-8000-000000000002", "Deep Thought", "", true) + `, ` +
		session("42424242-0000-4000-8000-000000000003", "Eddie", "", false) + `, ` +
		session("42424242-0000-4000-8000-000000000004", "Hactar", "codex", false) + `]}`
	if err := os.WriteFile(path, []byte(old), 0o644); err != nil {
		t.Fatal(err)
	}
	h := newHub(map[string]string{}, path)
	for title, unknown := range map[string]bool{"Deep Thought": true, "Eddie": false, "Hactar": true} {
		if got := byTitle(t, h, title).Snapshot().CostUnknown; got != unknown {
			t.Errorf("%s cost unknown %v, want %v", title, got, unknown)
		}
	}
	if !h.Dispatcher.Snapshot().CostUnknown {
		t.Error("a launched dispatcher saved without a cost shows a known cost")
	}

	var all, none spend
	for _, a := range h.Agents() {
		all.add(a.Snapshot())
	}
	none.add(byTitle(t, h, "Deep Thought").Snapshot())
	if all.String() != "$0.00+" || none.String() != "" || (spend{}).String() != "$0.00" {
		t.Fatalf("totals %q, %q, %q; want $0.00+, no amount, $0.00", all, none, spend{})
	}
}

func TestClaudeHistoryComesBackWhenTheFolderIsASymlink(t *testing.T) {
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("CLAUDE_CONFIG_DIR", "")
	base, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	magrathea := filepath.Join(base, "magrathea")
	heartOfGold := filepath.Join(base, "heart-of-gold")
	if err := os.Mkdir(magrathea, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(magrathea, heartOfGold); err != nil {
		t.Fatal(err)
	}
	h := newHub(nil, "")
	a := wallSession(t, h, Meta{Title: "Deep Thought", Cwd: heartOfGold})
	dir := filepath.Join(home, ".claude", "projects", slugRE.ReplaceAllString(magrathea, "-"))
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	line := `{"type":"user","message":{"role":"user","content":"What is the answer?"}}` + "\n"
	if err := os.WriteFile(filepath.Join(dir, a.Meta.ID+".jsonl"), []byte(line), 0o644); err != nil {
		t.Fatal(err)
	}
	claudeDriver{}.history(a)
	if u := userTexts(a.Snapshot()); len(u) == 0 || u[len(u)-1] != "What is the answer?" {
		t.Fatalf("You rows after restart: %q", u)
	}
}
