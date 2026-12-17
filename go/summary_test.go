package main

import (
	"strings"
	"testing"
)

func TestThePRSummaryHasTheGoalPromptsFilesNotesAndCost(t *testing.T) {
	s := Snapshot{
		Meta: Meta{Title: "Fix the Improbability Drive", Goal: "Steal the Heart of Gold", Brief: "Make the drive improbable again"},
		Entries: []Entry{
			{Kind: EntryUser, Text: "Make the drive improbable again"},
			{Kind: EntryAssistant, Text: "Done, it now turns missiles into whales."},
			{Kind: EntryUser, Text: "Also fix the cup of tea"},
		},
		Cost: 3.5,
	}
	s.Meta.Notes = []Note{{Path: "drive/improbable.go", Start: 42, Lines: []string{"x"}, Text: "Seeded from a strong Brownian motion producer"}}
	w := sessionWork{Files: []fileWork{{"drive/improbable.go", "committed"}, {"tea.go", "uncommitted"}}}
	got := prSummary(s, w)
	for _, want := range []string{
		"Fix the Improbability Drive", "Steal the Heart of Gold",
		"Make the drive improbable again", "Also fix the cup of tea",
		"`drive/improbable.go` (committed)", "`tea.go` (uncommitted)",
		"drive/improbable.go:42", "Brownian motion",
		"$3.50",
	} {
		if !strings.Contains(got, want) {
			t.Errorf("summary is missing %q:\n%s", want, got)
		}
	}
	if strings.Contains(got, "missiles into whales") {
		t.Errorf("the summary includes the agent's replies:\n%s", got)
	}

	s.CostUnknown, s.Meta.Provider = true, "codex"
	if got := prSummary(s, w); !strings.Contains(got, "Codex does not report cost") {
		t.Errorf("unknown cost reads:\n%s", got)
	}
}

func TestTheDispatcherCanFetchASessionsPRSummary(t *testing.T) {
	h := newHub(nil, "")
	wallSession(t, h, Meta{Title: "Zaphod", Cwd: t.TempDir(), Goal: "Steal the Heart of Gold", Cost: costOf(1)})
	out, err := (&mcpServer{hub: h}).call("session_summary", map[string]any{"session": "Zaphod"})
	if err != nil || !strings.Contains(out, "Steal the Heart of Gold") {
		t.Fatalf("session_summary: %q %v", out, err)
	}
}
