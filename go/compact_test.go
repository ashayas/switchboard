package main

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"
)

func TestIdleCompactDue(t *testing.T) {
	big := idleCompactMinContext + 1
	cases := []struct {
		name        string
		idle        time.Duration
		ctx         int
		workersBusy bool
		compacted   bool
		want        bool
	}{
		{"idle past the threshold with a large context", idleCompactAfter, big, false, false, true},
		{"not idle long enough", idleCompactAfter - time.Second, big, false, false, false},
		{"the cache may already have expired", compactDeadline, big, false, false, false},
		{"long after the cache expired", 3 * time.Hour, big, false, false, false},
		{"small context", idleCompactAfter, idleCompactMinContext, false, false, false},
		{"a session it started is still running", idleCompactAfter, big, true, false, false},
		{"already compacted this idle stretch", idleCompactAfter, big, false, true, false},
	}
	for _, c := range cases {
		if got := idleCompactDue(c.idle, c.ctx, c.workersBusy, c.compacted); got != c.want {
			t.Errorf("%s: idleCompactDue = %v, want %v", c.name, got, c.want)
		}
	}
}

func idleDispatcher(t *testing.T) (*Hub, *stubDriver) {
	t.Helper()
	now := time.Date(2026, 11, 29, 12, 0, 0, 0, time.UTC)
	clock = func() time.Time { return now }
	t.Cleanup(func() { clock = time.Now })
	h := newHub(nil, "")
	d := h.Dispatcher
	drv := &stubDriver{}
	d.drv = drv
	d.Send("Plan the improbability drive")
	endTurn(d)
	d.mu.Lock()
	d.ctxUsed = idleCompactMinContext + 1
	d.mu.Unlock()
	later := now.Add(idleCompactAfter)
	clock = func() time.Time { return later }
	return h, drv
}

func TestIdleDispatcherCompactsOnceAndShowsANote(t *testing.T) {
	h, drv := idleDispatcher(t)
	d := h.Dispatcher

	h.compactIdleDispatcher()
	if got := drv.delivered(); !slices.Equal(got, []string{"Plan the improbability drive", "/compact"}) {
		t.Fatalf("sent %q, want the user message then /compact", got)
	}
	if s := d.Snapshot(); s.State != Working {
		t.Fatalf("while compacting the dispatcher is %s, want Working", s.State)
	}
	for _, e := range d.Snapshot().Entries {
		if e.Text == "/compact" {
			t.Fatal("the transcript shows the raw /compact message")
		}
	}

	d.event(func() bool {
		return claudeApply(d, nil, map[string]any{"type": "system", "subtype": "compact_boundary",
			"compact_metadata": map[string]any{"trigger": "manual", "pre_tokens": 182000.0, "post_tokens": 11000.0}})
	})
	endTurn(d)
	s := d.Snapshot()
	if last := s.Entries[len(s.Entries)-1]; last.Kind != EntryNote || last.Text != "Compacted the conversation from 182k to 11k tokens" {
		t.Fatalf("last entry is %+v, want a compaction note", last)
	}
	if s.CtxUsed != 11000 {
		t.Fatalf("context after compaction is %d, want 11000", s.CtxUsed)
	}

	d.mu.Lock()
	d.ctxUsed = idleCompactMinContext + 1
	d.mu.Unlock()
	h.compactIdleDispatcher()
	if got := drv.delivered(); len(got) != 2 {
		t.Fatalf("compacted again in the same idle stretch: sent %q", got)
	}
}

func TestIdleCompactWaitsForSessionsTheDispatcherStarted(t *testing.T) {
	h, drv := idleDispatcher(t)
	mine, _ := h.New(Meta{Cwd: t.TempDir(), Mode: "default", Parent: "dispatcher"}, false)
	users, _ := h.New(Meta{Cwd: t.TempDir(), Mode: "default"}, false)
	set := func(a *Agent, s State) {
		a.mu.Lock()
		a.State = s
		a.mu.Unlock()
	}
	set(users, Working)

	for _, s := range []State{Working, Starting, Background} {
		set(mine, s)
		h.compactIdleDispatcher()
		if got := drv.delivered(); len(got) != 1 {
			t.Fatalf("compacted while a session it started was %s: sent %q", s, got)
		}
	}

	set(mine, Done)
	h.compactIdleDispatcher()
	if got := drv.delivered(); len(got) != 2 {
		t.Fatalf("did not compact once its sessions were done: sent %q", got)
	}
}

func TestMessagesDuringIdleCompactionWaitForIt(t *testing.T) {
	h, drv := idleDispatcher(t)
	d := h.Dispatcher
	h.compactIdleDispatcher()

	d.Send("Are we there yet?")
	d.SendNow("Now, please")
	h.mu.Lock()
	h.reports = append(h.reports, "Deep Thought finished its turn.")
	h.mu.Unlock()
	h.flushReports()
	if got := drv.delivered(); len(got) != 2 {
		t.Fatalf("delivered during compaction: %q", got)
	}
	if drv.interrupts != 0 {
		t.Fatal("Send now interrupted the compaction")
	}

	want := "Are we there yet?\n\nNow, please\n\n[switchboard]\nDeep Thought finished its turn."
	after := func() string { return strings.Join(drv.delivered()[2:], "\n\n") }
	for i := 0; i < 2 && after() != want; i++ {
		endTurn(d)
		waitFor(t, d, "next turn", func(s Snapshot) bool { return s.State == Working })
	}
	if got := after(); got != want {
		t.Fatalf("after compaction sent %q, want %q", got, want)
	}
}

func TestReplayShowsCompactionAsANote(t *testing.T) {
	t.Setenv("HOME", t.TempDir())
	cwd := t.TempDir()
	a := newAgent(newHub(nil, ""), Meta{ID: "cmp", Cwd: cwd})
	dir := claudeProjectDir(cwd)
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	lines := `{"type":"user","message":{"role":"user","content":"Remember PELICAN"}}
{"type":"system","subtype":"compact_boundary","compactMetadata":{"trigger":"manual","preTokens":27259,"postTokens":10721}}
{"type":"user","isCompactSummary":true,"isVisibleInTranscriptOnly":true,"message":{"role":"user","content":"This session is being continued from a previous conversation."}}
{"type":"user","message":{"role":"user","content":"<command-name>/compact</command-name>"}}
{"type":"user","message":{"role":"user","content":"<local-command-stdout>Compacted </local-command-stdout>"}}
`
	if err := os.WriteFile(filepath.Join(dir, "cmp.jsonl"), []byte(lines), 0o644); err != nil {
		t.Fatal(err)
	}
	claudeDriver{}.history(a)
	var got []string
	for _, e := range a.Entries {
		got = append(got, e.Text)
	}
	if want := []string{"Remember PELICAN", "Compacted the conversation from 27k to 10k tokens"}; !slices.Equal(got, want) {
		t.Fatalf("replayed entries %q, want %q", got, want)
	}
}
