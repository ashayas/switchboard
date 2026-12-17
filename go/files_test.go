package main

import (
	"testing"

	caution "github.com/nullentropy/caution"
)

func testLinker() *fileLinker {
	have := map[string]bool{"/w/links.go": true, "/w/a/b.go": true, "/h/notes.md": true, "/etc/hosts": true, "/w/My File.txt": true}
	return &fileLinker{cwd: "/w", home: "/h", exists: func(p string) bool { return have[p] }}
}

func linked(spans []caution.Span) map[string]string {
	out := map[string]string{}
	for _, s := range spans {
		if s.Action != "" {
			out[s.Text] = s.Action
		}
	}
	return out
}

func TestPaths(t *testing.T) {
	got := linked(testLinker().linkSpans(caution.Span{Text: "see links.go:29, a/b.go:3:7 and ~/notes.md. Also /etc/hosts and file:///w/My%20File.txt or ./a/b.go"}))
	want := map[string]string{
		"links.go:29":             "file:///w/links.go",
		"a/b.go:3:7":              "file:///w/a/b.go",
		"~/notes.md":              "file:///h/notes.md",
		"/etc/hosts":              "file:///etc/hosts",
		"file:///w/My%20File.txt": "file:///w/My%20File.txt",
		"./a/b.go":                "file:///w/a/b.go",
	}
	if len(got) != len(want) {
		t.Fatalf("got %v", got)
	}
	for k, v := range want {
		if got[k] != v {
			t.Fatalf("%q: got %q want %q (all %v)", k, got[k], v, got)
		}
	}
}

func TestPathMisses(t *testing.T) {
	text := "missing.go and/or v1.5.0 x/links.go https://example.com/links.go user@links.go"
	if got := linked(testLinker().linkSpans(caution.Span{Text: text})); len(got) != 1 || got["https://example.com/links.go"] == "" {
		t.Fatalf("got %v", got)
	}
}

func TestPathText(t *testing.T) {
	spans := testLinker().linkSpans(caution.Span{Text: "open links.go now", Mono: true})
	var s string
	for _, sp := range spans {
		s += sp.Text
		if !sp.Mono {
			t.Fatal("lost span style")
		}
	}
	if s != "open links.go now" {
		t.Fatalf("text %q", s)
	}
}

func TestMdPath(t *testing.T) {
	got := linked(testLinker().markdown("[the file](a/b.go:12) and [gone](nope.go) and `links.go`"))
	if got["the file"] != "file:///w/a/b.go" || got["links.go"] != "file:///w/links.go" || len(got) != 2 {
		t.Fatalf("got %v", got)
	}
}

func TestNoLinker(t *testing.T) {
	if got := linked(markdownSpans("[f](a/b.go) links.go")); len(got) != 0 {
		t.Fatalf("got %v", got)
	}
}
