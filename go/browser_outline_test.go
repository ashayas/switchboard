package main

import (
	"strings"
	"testing"
)

func TestBuildOutline(t *testing.T) {
	nodes := []axNode{
		{ID: "1", Role: "RootWebArea", Name: "Example Domain", Children: []string{"2"}},
		{ID: "2", Parent: "1", Role: "generic", Children: []string{"3", "5", "7", "9", "11"}},
		{ID: "3", Parent: "2", Role: "heading", Name: "Example Domain", Level: "1", Children: []string{"4"}},
		{ID: "4", Parent: "3", Role: "StaticText", Name: "Example Domain"},
		{ID: "5", Parent: "2", Role: "paragraph", Children: []string{"6"}},
		{ID: "6", Parent: "5", Role: "StaticText", Name: "This   domain is\nfor examples."},
		{ID: "7", Parent: "2", Role: "link", Name: "More information", Backend: 42, Children: []string{"8"}},
		{ID: "8", Parent: "7", Role: "StaticText", Name: "More information", Children: []string{"8b"}},
		{ID: "8b", Parent: "8", Role: "InlineTextBox", Name: "More information"},
		{ID: "9", Parent: "2", Ignored: true, Role: "none", Children: []string{"10"}},
		{ID: "10", Parent: "9", Role: "textbox", Name: "Search", Value: "cats", Backend: 43, States: []string{"disabled"}},
		{ID: "11", Parent: "2", Role: "button", Name: "No backend"},
	}
	got, refs := buildOutline(nodes)
	want := `- heading "Example Domain" level=1
- paragraph
  - text "This domain is for examples."
- link "More information" [ref=e1]
- textbox "Search" value="cats" disabled [ref=e2]
- button "No backend"
`
	if got != want {
		t.Fatalf("outline:\n%s\nwant:\n%s", got, want)
	}
	if refs["e1"] != 42 || refs["e2"] != 43 || len(refs) != 2 {
		t.Fatalf("refs = %v", refs)
	}
}

func TestBuildOutlineCutsLongPages(t *testing.T) {
	nodes := []axNode{{ID: "r", Role: "RootWebArea"}}
	for i := range outlineMaxLines + 50 {
		id := "n" + strings.Repeat("x", i+1)
		nodes[0].Children = append(nodes[0].Children, id)
		nodes = append(nodes, axNode{ID: id, Parent: "r", Role: "paragraph", Name: "p"})
	}
	got, _ := buildOutline(nodes)
	if n := strings.Count(got, "\n"); n != outlineMaxLines+1 || !strings.Contains(got, "cut short") {
		t.Fatalf("got %d lines", n)
	}
}

func TestContainedPoint(t *testing.T) {
	x, y, ok := containedPoint(320, 300, 640, 600, 1280, 800)
	if !ok || x != 640 || y != 400 {
		t.Fatalf("got %v %v %v", x, y, ok)
	}
	if _, _, ok := containedPoint(320, 50, 640, 600, 1280, 800); ok {
		t.Fatal("a point in the letterbox mapped onto the page")
	}
}
