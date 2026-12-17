package main

import (
	"testing"
)

func TestPickingAFileReplacesOnlyTheMentionAtTheCaret(t *testing.T) {
	files := []string{"docs/towel.md", "web/src/Towel.tsx", "web/src/app.tsx", "README.md"}
	got := rankFiles(files, "tow", 8)
	if len(got) != 2 || got[0] != "docs/towel.md" {
		t.Fatalf("ranked %v", got)
	}
	value := "look at @Tow and fix it"
	caret := len([]rune("look at @Tow"))
	if out := insertMention(value, caret, "web/src/Towel.tsx"); out != "look at @web/src/Towel.tsx and fix it" {
		t.Fatalf("got %q", out)
	}
	if _, _, ok := mentionToken("mail arthur@example.example", -1); ok {
		t.Fatal("an email address is not a mention")
	}
}
