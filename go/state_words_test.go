package main

import (
	"encoding/json"
	"slices"
	"strings"
	"testing"
)

func listedTitles(t *testing.T, m *mcpServer, state string) []string {
	t.Helper()
	out, err := m.call("list_sessions", map[string]any{"state": state})
	if err != nil {
		t.Fatal(err)
	}
	var rows []map[string]any
	_ = json.Unmarshal([]byte(strings.SplitN(out, "\n", 2)[0]), &rows)
	var titles []string
	for _, r := range rows {
		titles = append(titles, r["title"].(string))
	}
	return titles
}

func TestTheStateFilterTakesTheNewWordsAndTheOldOnes(t *testing.T) {
	h := newHub(nil, "")
	m := &mcpServer{hub: h}
	wallSession(t, h, Meta{Title: "Arthur", Cwd: t.TempDir()}).State = Done
	wallSession(t, h, Meta{Title: "Marvin", Cwd: t.TempDir()}).State = Ended
	wallSession(t, h, Meta{Title: "Ford", Cwd: t.TempDir()}).State = Background
	wallSession(t, h, Meta{Title: "Zaphod", Cwd: t.TempDir()}).State = NeedsYou

	for state, want := range map[string]string{
		"Done": "Arthur", "done": "Arthur", "Ready": "Arthur",
		"Ended": "Marvin", "Stopped": "Marvin", "stopped": "Marvin",
		"Background work": "Ford", "Background": "Ford",
		"Needs you": "Zaphod",
	} {
		if got := listedTitles(t, m, state); !slices.Equal(got, []string{want}) {
			t.Errorf("state %q lists %q, want %s", state, got, want)
		}
	}
	out, _ := m.call("list_sessions", map[string]any{})
	for _, word := range []string{`"state":"Done"`, `"state":"Ended"`, `"state":"Background work"`} {
		if !strings.Contains(out, word) {
			t.Errorf("list_sessions rows have no %s: %s", word, out)
		}
	}
}
