package main

import (
	"strings"
	"testing"
)

const copyMD = "# Towels\n\nAlways know **where** yours is, see `towel.go` and [the guide](https://hhgttg.example).\n\n- dry\n- dent\n\n```\nfor {\n\n}\n```\n\nDone."

func TestCopyAsMarkdownRebuildsTheWholeMessage(t *testing.T) {
	spans := markdownSpans(copyMD)
	got := selectionMarkdown(spans, 0, len(spanText(spans)))
	want := "**Towels**\n\nAlways know **where** yours is, see `towel.go` and [the guide](https://hhgttg.example).\n\n- dry\n- dent\n\n```\nfor {\n\n}\n```\n\nDone."
	if got != want {
		t.Fatalf("got\n%s\nwant\n%s", got, want)
	}
}

func TestCopyAsMarkdownKeepsStylesInAPartialSelection(t *testing.T) {
	spans := markdownSpans(copyMD)
	text := spanText(spans)
	from := strings.Index(text, "here")
	to := strings.Index(text, "guide") + len("guide")
	got := selectionMarkdown(spans, from, to)
	want := "**here** yours is, see `towel.go` and [the guide](https://hhgttg.example)"
	if got != want {
		t.Fatalf("got %q, want %q", got, want)
	}

	from = strings.Index(text, "dent")
	to = strings.Index(text, "}") + 1
	got = selectionMarkdown(spans, from, to)
	want = "dent\n\n```\nfor {\n\n}\n```"
	if got != want {
		t.Fatalf("got %q, want %q", got, want)
	}
}
