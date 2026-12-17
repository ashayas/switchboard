package main

import (
	"fmt"
	"slices"
	"strings"
	"testing"
)

func TestAgencyMode(t *testing.T) {
	a, _ := stubAgent(t)
	above := func(mode, granted string) bool {
		return slices.ContainsFunc(a.hub.startReasons("", a.Meta.Cwd, mode, granted), func(w string) bool { return strings.Contains(w, " is above ") })
	}
	for _, c := range []struct {
		mode, granted string
		want          bool
	}{
		{"acceptEdits", "", true},
		{"acceptEdits", "acceptEdits", false},
		{"auto", "acceptEdits", true},
		{"plan", "plan", false},
		{"bypassPermissions", "bypassPermissions", true},
	} {
		if got := above(c.mode, c.granted); got != c.want {
			t.Errorf("%s with %q: %v", c.mode, c.granted, got)
		}
	}
}

func TestHandoffBrief(t *testing.T) {
	s := Snapshot{Branch: "switchboard/towel-1a2b", Entries: []Entry{
		{Kind: EntryUser, Text: "Find a towel for Arthur"},
		{Kind: EntryAssistant, Text: "Looking"},
		{Kind: EntryUser, Text: "Hurry, the Vogons"},
		{Kind: EntryAssistant, Text: "Packed the beach towel"},
	}}
	s.Meta.ID, s.Meta.Title, s.Meta.Goal, s.Meta.Cwd = "1a2b3c4d", "Towel", "Leave Earth", "/src/guide"
	w := sessionWork{Files: []fileWork{{Path: "bag.txt", Status: "uncommitted"}}}
	got := handoffBrief(s, w, "Add a toothbrush", true, "")
	for _, want := range []string{`"Towel" (1a2b3c4d)`, "Goal: Leave Earth", "Folder: /src/guide", "Branch: switchboard/towel-1a2b",
		"branched from switchboard/towel-1a2b", "Its first prompt:\nFind a towel for Arthur", "Its reply:\nPacked the beach towel", "It answered it.",
		"- uncommitted bag.txt", "The user's instruction:\nAdd a toothbrush"} {
		if !strings.Contains(got, want) {
			t.Errorf("brief lacks %q:\n%s", want, got)
		}
	}
	if got := handoffBrief(s, sessionWork{}, "", false, ""); strings.Contains(got, "branched from") || !strings.Contains(got, "edited no files") || !strings.Contains(got, "Carry on") {
		t.Errorf("idle brief:\n%s", got)
	}
}

func TestHandoffBriefAfterLimit(t *testing.T) {
	limit := "You've hit your org's monthly spend limit · resets Jan 1, 12am (UTC)"
	users := []string{
		"Design a pager rota for the platform team",
		"Turn the design into a one-page doc",
		"Move the escalation table to the top",
		"Add who covers public holidays",
		"Shorten the intro",
		"Looks good, ship the doc",
		"Does PagerDuty support follow-the-sun overrides?",
	}
	var es []Entry
	for i, u := range users[:6] {
		es = append(es, Entry{Kind: EntryUser, Text: u}, Entry{Kind: EntryTool, Tool: "Read", Text: "notes.md"},
			Entry{Kind: EntryAssistant, Text: fmt.Sprintf("Reply %d done.", i+1)})
	}
	es = append(es,
		Entry{Kind: EntryUser, Text: users[6]},
		Entry{Kind: EntryAssistant, Text: "Checking the PagerDuty docs."},
		Entry{Kind: EntryAssistant, Text: limit},
		Entry{Kind: EntryError, Text: limit},
	)
	s := Snapshot{State: Done, Entries: es}
	s.Meta.ID, s.Meta.Title, s.Meta.Cwd = "8b9a30c5", "Rota", "/src/rota"
	file := "/home/u/.claude/projects/-src-rota/8b9a30c5.jsonl"
	got := handoffBrief(s, sessionWork{}, "", false, file)
	for _, want := range slices.Concat(users[1:6], []string{
		"Its first prompt:\n" + users[0], "Reply 1 done.", "Reply 2 done.", "Reply 6 done.",
		"Its last user message:\n" + users[6], "Checking the PagerDuty docs.", "stopped on an error before finishing", file}) {
		if !strings.Contains(got, want) {
			t.Errorf("brief lacks %q:\n%s", want, got)
		}
	}
	if n := strings.Count(got, "spend limit"); n != 1 {
		t.Errorf("limit error shown %d times, want once in the status:\n%s", n, got)
	}

	long := strings.Repeat("word ", 1000)
	es = nil
	for i := range 12 {
		es = append(es, Entry{Kind: EntryUser, Text: fmt.Sprintf("Question %d", i)}, Entry{Kind: EntryAssistant, Text: fmt.Sprintf("Answer %d %s end %d", i, long, i)})
	}
	s.Entries = es
	got = handoffBrief(s, sessionWork{}, "", false, file)
	for i := range 12 {
		if !strings.Contains(got, fmt.Sprintf("Question %d\n", i)) {
			t.Errorf("brief lacks question %d", i)
		}
	}
	if !strings.Contains(got, "end 11") || !strings.Contains(got, "end 10") || strings.Contains(got, "end 0") || !strings.Contains(got, "Answer 0 word") {
		t.Errorf("want the newest replies in full and the oldest trimmed:\n%s", got)
	}
	if len([]rune(got)) > 2*handoffReplyBudget || !strings.Contains(got, file) || !strings.Contains(got, "It answered it.") {
		t.Errorf("long brief, %d runes:\n%.2000s", len([]rune(got)), got)
	}
}

func TestHandoffFolder(t *testing.T) {
	a, _ := namedStub(t, "Towel")
	m := &mcpServer{hub: a.hub}
	args := map[string]any{"prompt": "Add a toothbrush"}
	if err := m.handOff(a, args); err != nil {
		t.Fatal(err)
	}
	if args["folder"] != a.Meta.Cwd || args["worktree"] != false || args["base"] != nil {
		t.Fatalf("idle source: %v", args)
	}
	a.Send("Find a towel")
	a.mu.Lock()
	a.Branch = "switchboard/towel"
	a.mu.Unlock()
	args = map[string]any{"prompt": "Add a toothbrush"}
	if err := m.handOff(a, args); err != nil {
		t.Fatal(err)
	}
	if args["worktree"] != true || args["base"] != "switchboard/towel" {
		t.Fatalf("working source: %v", args)
	}
	args = map[string]any{"prompt": "x", "folder": "/elsewhere"}
	if err := m.handOff(a, args); err != nil {
		t.Fatal(err)
	}
	if _, set := args["worktree"]; set {
		t.Fatalf("other folder: %v", args)
	}
}

func TestOperatorNames(t *testing.T) {
	a, _ := stubAgent(t)
	m := &mcpServer{hub: a.hub}
	if _, err := m.call("create_operator", map[string]any{"name": "Zaphod", "specialty": "tests"}); err != nil {
		t.Fatal(err)
	}
	o, ok := m.hub.Settings().operatorNamed("@zaphod")
	if !ok || !o.AutoPick || o.agency() != agencyWorker {
		t.Fatalf("created %+v", o)
	}
	for _, name := range []string{"ZAPHOD", "Dispatcher", " "} {
		if _, err := m.call("create_operator", map[string]any{"name": name}); err == nil {
			t.Errorf("create %q was allowed", name)
		}
	}
	if _, err := m.call("update_operator", map[string]any{"operator": "zaphod", "auto_pick": false, "agency": "advisor"}); err != nil {
		t.Fatal(err)
	}
	if o, _ = m.hub.Settings().operatorNamed("Zaphod"); o.AutoPick || o.Specialty != "tests" || o.mode() != "plan" {
		t.Fatalf("updated %+v", o)
	}
}

func TestOperatorIcon(t *testing.T) {
	var o Operator
	if err := setOperatorFields(&o, map[string]any{"icon": " Rocket "}); err != nil || o.Icon != "rocket" {
		t.Fatalf("rocket: %v %q", err, o.Icon)
	}
	if err := setOperatorFields(&o, map[string]any{"icon": "dragon"}); err == nil {
		t.Fatal("dragon accepted")
	}
	if got := operatorGlyph(Operator{}); got != operatorIcons[0].glyph {
		t.Fatalf("default %q", got)
	}
}
