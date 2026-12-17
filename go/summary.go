package main

import (
	"fmt"
	"strings"

	caution "github.com/nullentropy/caution"
)

func (v *View) copySummary(a *Agent) {
	text := prSummary(a.Snapshot(), v.hub.work(a))
	v.s.Update(func() { v.s.WriteClipboard(text) })
}

func prSummary(s Snapshot, w sessionWork) string {
	var b strings.Builder
	fmt.Fprintf(&b, "## %s\n\n", s.Meta.Title)
	if s.Meta.Goal != "" {
		fmt.Fprintf(&b, "Goal: %s\n", s.Meta.Goal)
	}
	agent := providerName(s.Meta.Provider)
	if s.Branch != "" {
		agent += ", branch `" + s.Branch + "`"
	}
	fmt.Fprintf(&b, "Agent: %s\n", agent)
	switch {
	case !s.CostUnknown:
		fmt.Fprintf(&b, "Cost: $%.2f\n", s.Cost)
	case s.Meta.Provider == "codex" || s.Meta.Provider == "gemini":
		fmt.Fprintf(&b, "Cost: unknown, %s does not report cost\n", providerName(s.Meta.Provider))
	default:
		b.WriteString("Cost: unknown\n")
	}

	var prompts []string
	for _, e := range s.Entries {
		if e.Kind == EntryUser && strings.TrimSpace(e.Text) != "" {
			prompts = append(prompts, e.Text)
		}
	}
	if len(prompts) == 0 && s.Meta.Brief != "" {
		prompts = []string{s.Meta.Brief}
	}
	b.WriteString("\n### Prompts\n\n")
	if len(prompts) == 0 {
		b.WriteString("None.\n")
	}
	for i, p := range prompts {
		fmt.Fprintf(&b, "%d. %s\n", i+1, strings.ReplaceAll(strings.TrimSpace(p), "\n", "\n   "))
	}

	b.WriteString("\n### Files\n\n")
	if len(w.Files) == 0 {
		b.WriteString("None recorded.\n")
	}
	for _, f := range w.Files {
		fmt.Fprintf(&b, "- `%s` (%s)\n", f.Path, strings.ReplaceAll(f.Status, "_", " "))
	}
	if len(w.Conflicts) > 0 {
		fmt.Fprintf(&b, "\nConflicts with the base branch in: %s\n", strings.Join(w.Conflicts, ", "))
	}

	if len(s.Meta.Notes) > 0 {
		b.WriteString("\n### Notes\n\n")
		for _, n := range s.Meta.Notes {
			fmt.Fprintf(&b, "- `%s:%d`: %s\n", n.Path, n.Start, strings.Join(strings.Fields(n.Text), " "))
		}
	}
	return b.String()
}

func (v *View) goalBriefs() *caution.Node {
	if v.goal == "" {
		return nil
	}
	var kids []*caution.Node
	key := v.goal
	for _, a := range v.shown {
		t := v.tiles[a]
		if t == nil || t.snap.Meta.Brief == "" {
			continue
		}
		title, brief := t.snap.Meta.Title, t.snap.Meta.Brief
		key += "\x00" + title + "\x00" + brief
		kids = append(kids, caution.VStack().Gap(4).Pad(12).Bg("$panel").Radius(10).Border("$edgeSoft", 1).Align("stretch").Kids(
			caution.Label(title).FontSize(13).Weight(620),
			caution.Label(brief).FontSize(12).Color("$inkDim").Wrap().Selectable(),
		))
	}
	if len(kids) == 0 {
		return nil
	}
	if key != v.briefKey || v.briefs == nil {
		v.briefKey = key
		v.briefs = caution.VStack().Gap(8).Align("stretch").Kids(
			append([]*caution.Node{caution.Label("DISPATCHER PROMPTS").FontSize(11).Weight(650).Color("$inkDim")}, kids...)...)
	}
	return v.briefs
}
