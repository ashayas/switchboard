package main

import (
	"strings"
	"testing"

	"switchboard/platform"
)

func TestKeepReasons(t *testing.T) {
	cases := map[string]cleanFacts{
		"uncommitted": {open: "2 uncommitted files"},
		"open PR":     {openPR: "https://github.com/o/r/pull/12505"},
		"no PR":       {pushedNoPR: "capabilities-ux"},
		"asks":        {asks: true},
		"server":      {servers: []platform.Server{{Name: "node", Port: 5173}}},
		"unchecked":   {unchecked: []string{"its PR"}},
	}
	for name, f := range cases {
		if len(keepReasons(f)) != 1 {
			t.Errorf("%s: %v", name, keepReasons(f))
		}
	}
	if r := keepReasons(cleanFacts{}); len(r) != 0 {
		t.Errorf("clean session kept: %v", r)
	}
}

func TestPlanCleanup(t *testing.T) {
	rows := planCleanup([]cleanSession{
		{title: "a", goal: "Ship SSO", finished: true},
		{title: "b", goal: "Ship SSO", finished: true, keep: []string{"open PR x"}},
		{title: "c", goal: "Billing", finished: true},
		{title: "d", goal: "Billing", finished: false},
		{title: "e", finished: true},
		{title: "f", finished: true, keep: []string{"its last reply asks you something"}},
		{title: "g", finished: false},
	})
	var got []string
	for _, r := range rows {
		got = append(got, r.title()+map[bool]string{true: "+", false: "-"}[r.clear()])
	}
	if want := "e+ Ship SSO- f-"; strings.Join(got, " ") != want {
		t.Fatalf("rows = %v, want %s", got, want)
	}
	if r := rows[1].reasons(); len(r) != 1 || r[0] != "b: open PR x" {
		t.Fatalf("goal reasons = %v", r)
	}
}

func TestReplyAsks(t *testing.T) {
	for text, want := range map[string]bool{
		"Pushed the branch. Want me to open the PR?":              true,
		"Done.\n\n## Open questions\n1. Keep the old flag":        true,
		"Merged and cleaned up the worktree.":                     false,
		"Fixed it.\n```go\nif ok? {\n```\nTests pass.":            false,
		"Which of these should ship first, A or B?\n\nAll green.": true,
	} {
		if replyAsks(text) != want {
			t.Errorf("replyAsks(%q) = %v", text, !want)
		}
	}
}
