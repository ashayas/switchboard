package main

import "testing"

func TestSearchTitle(t *testing.T) {
	s := Snapshot{Meta: Meta{Title: "Fix Login Bug", Prompt: "the login page breaks"}}
	ok, snip := searchSession(s, searchWords("login BUG"))
	if !ok || snip != "" {
		t.Fatalf("got %v %q", ok, snip)
	}
}

func TestSearchPrompt(t *testing.T) {
	s := Snapshot{Meta: Meta{Title: "Auth", Prompt: "Users report the   session cookie expires early"}}
	ok, snip := searchSession(s, searchWords("cookie"))
	if !ok || snip != "Users report the session cookie expires early" {
		t.Fatalf("got %v %q", ok, snip)
	}
}

func TestSearchBrief(t *testing.T) {
	s := Snapshot{Meta: Meta{Title: "Auth", Brief: "rotate keys"}}
	if ok, _ := searchSession(s, searchWords("rotate")); !ok {
		t.Fatal("brief not matched")
	}
}

func TestSearchFields(t *testing.T) {
	s := Snapshot{Meta: Meta{Title: "x", Goal: "billing", Cwd: "/srv/payments", Host: "box", WorkBranch: "feat/refunds"}}
	if ok, _ := searchSession(s, searchWords("billing payments refunds")); !ok {
		t.Fatal("fields not matched")
	}
	s.Branch = "main"
	if ok, _ := searchSession(s, searchWords("refunds")); ok {
		t.Fatal("work branch used over live branch")
	}
}

func TestSearchAllWords(t *testing.T) {
	s := Snapshot{Meta: Meta{Title: "Fix login", Prompt: "page"}}
	if ok, _ := searchSession(s, searchWords("login signup")); ok {
		t.Fatal("matched with a missing word")
	}
	if ok, _ := searchSession(s, nil); !ok {
		t.Fatal("empty query hid a session")
	}
}

func TestSnippetWindow(t *testing.T) {
	text := "aaaaaaaaaa bbbbbbbbbb cccccccccc dddddddddd needle eeeeeeeeee ffffffffff"
	got := snippet(text, []string{"needle"}, 20)
	if got != "…ddddd needle eeeeeee…" {
		t.Fatalf("got %q", got)
	}
}
