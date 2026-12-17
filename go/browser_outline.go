package main

import (
	"fmt"
	"strings"

	"github.com/chromedp/cdproto/cdp"
)

type axNode struct {
	ID, Parent        string
	Children          []string
	Ignored           bool
	Role, Name, Value string
	Level             string
	States            []string
	Backend           int64
}

const (
	outlineMaxLines = 600
	outlineMaxName  = 120
)

var refRoles = map[string]bool{
	"link": true, "button": true, "textbox": true, "searchbox": true, "checkbox": true, "radio": true,
	"combobox": true, "listbox": true, "option": true, "menuitem": true, "menuitemcheckbox": true,
	"menuitemradio": true, "tab": true, "switch": true, "slider": true, "spinbutton": true, "treeitem": true,
}

var passRoles = map[string]bool{
	"generic": true, "none": true, "presentation": true, "RootWebArea": true, "WebArea": true,
	"LayoutTable": true, "LayoutTableRow": true, "LayoutTableCell": true,
}

var dropRoles = map[string]bool{"InlineTextBox": true, "LineBreak": true, "ListMarker": true}

func buildOutline(nodes []axNode) (string, map[string]cdp.BackendNodeID) {
	byID := make(map[string]*axNode, len(nodes))
	for i := range nodes {
		byID[nodes[i].ID] = &nodes[i]
	}
	var roots []string
	for i := range nodes {
		if nodes[i].Parent == "" || byID[nodes[i].Parent] == nil {
			roots = append(roots, nodes[i].ID)
		}
	}
	refs := map[string]cdp.BackendNodeID{}
	var b strings.Builder
	lines := 0
	cut := false
	var walk func(id, parentName string, depth int)
	walk = func(id, parentName string, depth int) {
		n := byID[id]
		if n == nil || cut || dropRoles[n.Role] {
			return
		}
		name := strings.Join(strings.Fields(n.Name), " ")
		show := !n.Ignored && !passRoles[n.Role] && n.Role != ""
		if n.Role == "StaticText" && (name == "" || name == parentName) {
			show = false
		}
		if show && n.Role == "group" && name == "" {
			show = false
		}
		next := depth
		childParent := parentName
		if show {
			if lines >= outlineMaxLines {
				cut = true
				return
			}
			b.WriteString(strings.Repeat("  ", depth))
			b.WriteString("- ")
			b.WriteString(outlineLine(n, name, refs))
			b.WriteByte('\n')
			lines++
			next = depth + 1
			childParent = name
		}
		for _, c := range n.Children {
			walk(c, childParent, next)
		}
	}
	for _, r := range roots {
		walk(r, "", 0)
	}
	if cut {
		b.WriteString("(outline cut short; the page has more)\n")
	}
	if lines == 0 {
		return "(the page has no visible content)\n", refs
	}
	return b.String(), refs
}

func outlineLine(n *axNode, name string, refs map[string]cdp.BackendNodeID) string {
	role := n.Role
	if role == "StaticText" {
		role = "text"
	}
	parts := []string{role}
	if name != "" {
		parts = append(parts, fmt.Sprintf("%q", clipRunes(name, outlineMaxName)))
	}
	if v := strings.TrimSpace(n.Value); v != "" && v != name {
		parts = append(parts, fmt.Sprintf("value=%q", clipRunes(v, outlineMaxName)))
	}
	if n.Level != "" {
		parts = append(parts, "level="+n.Level)
	}
	parts = append(parts, n.States...)
	if refRoles[n.Role] && n.Backend != 0 {
		ref := fmt.Sprintf("e%d", len(refs)+1)
		refs[ref] = cdp.BackendNodeID(n.Backend)
		parts = append(parts, "[ref="+ref+"]")
	}
	return strings.Join(parts, " ")
}

func clipRunes(s string, n int) string {
	r := []rune(s)
	if len(r) <= n {
		return s
	}
	return string(r[:n]) + "..."
}
