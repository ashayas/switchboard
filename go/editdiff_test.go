package main

import (
	"fmt"
	"strings"
	"testing"
)

func kinds(lines []diffLine) string {
	var b strings.Builder
	for _, l := range lines {
		b.WriteByte(l.kind)
	}
	return b.String()
}

func TestEditDiffFromOldAndNewString(t *testing.T) {
	d := claudeEditDiff("Edit", map[string]any{
		"file_path":  "/towel/guide.txt",
		"old_string": "Don't Panic\nThe answer is 41\nMostly harmless",
		"new_string": "Don't Panic\nThe answer is 42\nMostly harmless",
	})
	if len(d) != 1 || d[0].path != "/towel/guide.txt" || d[0].added != 1 || d[0].deleted != 1 {
		t.Fatalf("got %+v", d)
	}
	if got := kinds(d[0].lines); got != " -+ " {
		t.Fatalf("kinds %q", got)
	}
	if l := d[0].lines[2]; l.text != "The answer is 42" || l.old != 0 || l.new != 0 {
		t.Fatalf("added line %+v; Edit snippets have no file positions", l)
	}
}

func TestEditDiffDropsFarContext(t *testing.T) {
	var old strings.Builder
	for i := 1; i <= 20; i++ {
		fmt.Fprintf(&old, "mouse %d\n", i)
	}
	nw := strings.Replace(old.String(), "mouse 10\n", "dolphin 10\n", 1)
	d := claudeEditDiff("Edit", map[string]any{"file_path": "/earth", "old_string": old.String(), "new_string": nw})
	if got := kinds(d[0].lines); got != "@   -+   @" {
		t.Fatalf("kinds %q", got)
	}
}

func TestMultiEditDiffKeepsEachEdit(t *testing.T) {
	d := claudeEditDiff("MultiEdit", map[string]any{
		"file_path": "/heart-of-gold/drive.go",
		"edits": []any{
			map[string]any{"old_string": "probability: 1", "new_string": "probability: infinite"},
			map[string]any{"old_string": "tea: false\ncrew: 2", "new_string": "tea: true\ncrew: 2\nrobot: marvin"},
		},
	})
	if len(d) != 1 || d[0].added != 3 || d[0].deleted != 2 {
		t.Fatalf("got %+v", d)
	}
	if got := kinds(d[0].lines); got != "@-+@-+ +" {
		t.Fatalf("kinds %q", got)
	}
	if d[0].lines[3].text != "Edit 2 of 2" {
		t.Fatalf("second header %+v", d[0].lines[3])
	}
}

func TestWriteDiffIsAllAdded(t *testing.T) {
	d := claudeEditDiff("Write", map[string]any{"file_path": "/magrathea/fjords.go", "content": "package magrathea\n\nconst Coast = \"Norway\"\n"})
	if len(d) != 1 || d[0].added != 3 || d[0].deleted != 0 {
		t.Fatalf("got %+v", d)
	}
	if got := kinds(d[0].lines); got != "+++" {
		t.Fatalf("kinds %q", got)
	}
	if d[0].lines[2].new != 3 || d[0].lines[2].text != `const Coast = "Norway"` {
		t.Fatalf("last line %+v", d[0].lines[2])
	}
}

func TestWriteResultPatchGivesPositions(t *testing.T) {
	d := claudePatchDiff(map[string]any{
		"filePath": "/magrathea/fjords.go",
		"structuredPatch": []any{map[string]any{
			"oldStart": float64(41), "oldLines": float64(2), "newStart": float64(41), "newLines": float64(2),
			"lines": []any{" // Slartibartfast", "-const Fjords = 41", "+const Fjords = 42"},
		}},
	})
	if len(d) != 1 || d[0].added != 1 || d[0].deleted != 1 || kinds(d[0].lines) != "@ -+" {
		t.Fatalf("got %+v", d)
	}
	if l := d[0].lines[3]; l.new != 42 {
		t.Fatalf("added line %+v", l)
	}
	if claudePatchDiff(map[string]any{"filePath": "/x", "structuredPatch": []any{}}) != nil {
		t.Fatal("an empty patch should leave the diff built from the input")
	}
}

func TestInlineDiffClipsAtTwenty(t *testing.T) {
	var content strings.Builder
	for i := 1; i <= 8000; i++ {
		fmt.Fprintf(&content, "entry %d: Mostly harmless.\n", i)
	}
	d := claudeEditDiff("Write", map[string]any{"file_path": "/guide/entries.txt", "content": content.String()})
	if d[0].added != 8000 {
		t.Fatalf("added %d", d[0].added)
	}
	lines, more := inlineLines(d)
	if len(lines) != inlineDiffMax || !more {
		t.Fatalf("got %d lines, more=%v", len(lines), more)
	}
	short := claudeEditDiff("Edit", map[string]any{"file_path": "/x", "old_string": "41", "new_string": "42"})
	if lines, more := inlineLines(short); len(lines) != 2 || more {
		t.Fatalf("short diff got %d lines, more=%v", len(lines), more)
	}
}

func TestCodexUnifiedDiff(t *testing.T) {
	d := codexChangeDiffs([]any{
		map[string]any{"path": "/vogon/poetry.md", "kind": map[string]any{"type": "update"},
			"diff": "@@ -3,2 +3,2 @@\n Oh freddled gruntbuggly,\n-Thy micturations\n+Thy micturations are to me\n"},
		map[string]any{"path": "/vogon/new.md", "kind": map[string]any{"type": "add"}, "diff": "a\nb\n"},
	})
	if len(d) != 2 || d[0].added != 1 || d[0].deleted != 1 || kinds(d[0].lines) != "@ -+" || d[0].lines[3].new != 4 {
		t.Fatalf("update %+v", d)
	}
	if d[1].added != 2 || kinds(d[1].lines) != "++" {
		t.Fatalf("add %+v", d[1])
	}
	lines, _ := inlineLines(d)
	if lines[0].kind != '@' || lines[0].text != "/vogon/poetry.md" {
		t.Fatalf("multi-file header %+v", lines[0])
	}
}

func TestGeminiDiffBlock(t *testing.T) {
	d := geminiDiffs(map[string]any{"content": []any{map[string]any{"type": "diff", "path": "/towel.txt",
		"oldText": "bring a towel\n", "newText": "always bring a towel\n"}}})
	if len(d) != 1 || d[0].added != 1 || d[0].deleted != 1 || d[0].lines[1].new != 1 {
		t.Fatalf("got %+v", d)
	}
}
