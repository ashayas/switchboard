package main

import (
	"fmt"
	"path/filepath"
	"slices"
	"strings"

	caution "github.com/nullentropy/caution"
)

func projectOf(m Meta) string {
	name := filepath.Base(m.Cwd)
	if m.Repo != "" {
		name = filepath.Base(m.Repo)
	}
	if m.Host != "" {
		name += " (" + m.Host + ")"
	}
	return name
}

func (v *View) projects() []string {
	var names []string
	for _, a := range v.order {
		if t := v.tiles[a]; t != nil {
			if p := projectOf(t.snap.Meta); !slices.Contains(names, p) {
				names = append(names, p)
			}
		}
	}
	slices.Sort(names)
	return names
}

func (v *View) syncProjects() {
	names := v.projects()
	if v.project != "" && !slices.Contains(names, v.project) {
		v.project = ""
		v.layoutWall()
	}
	if !slices.Equal(names, v.projNames) {
		v.projNames = names
		v.layoutWall()
	}
}

func (v *View) filterProject(name string) {
	if v.project == name {
		name = ""
	}
	v.project = name
	v.layoutWall()
}

type filterPick struct {
	title, project, op string
	checked, sep, isOp bool
}

func filterPicks(projects []string, ops []Operator, project, op string) []filterPick {
	var out []filterPick
	if len(projects) >= 2 {
		out = append(out, filterPick{title: "All projects", checked: project == ""})
		for _, p := range projects {
			out = append(out, filterPick{title: p, project: p, checked: p == project})
		}
	}
	if len(ops) > 0 {
		if len(out) > 0 {
			out = append(out, filterPick{sep: true})
		}
		out = append(out, filterPick{title: "All operators", isOp: true, checked: op == ""})
		for _, o := range ops {
			out = append(out, filterPick{title: o.Name, op: o.ID, isOp: true, checked: o.ID == op})
		}
	}
	return out
}

func filterLabel(picks []filterPick) string {
	var parts []string
	for _, p := range picks {
		if p.checked && (p.project != "" || p.op != "") {
			parts = append(parts, p.title)
		}
	}
	return strings.Join(parts, " · ")
}

const filterMaxW = 180.0

type filterSlot struct {
	row *caution.Node
	key string
}

func (v *View) filterRow(s *filterSlot, right bool) *caution.Node {
	picks := filterPicks(v.projNames, v.wallOperators(), v.project, v.opOnly)
	if len(picks) == 0 {
		return nil
	}
	key := fmt.Sprint(picks)
	if s.row != nil && s.key == key {
		return s.row
	}
	label := filterLabel(picks)
	items := make([]caution.ContextItem, len(picks))
	for i, p := range picks {
		if p.sep {
			items[i] = caution.ContextItem{Sep: true}
			continue
		}
		items[i] = caution.ContextItem{Title: p.title, Checked: p.checked, OnPick: func() {
			if p.isOp {
				v.opOnly = p.op
			} else {
				v.project = p.project
			}
			v.layoutWall()
		}}
	}
	w, border, color, tip := 30.0, "$edgeSoft", "$inkFaint", "Filter sessions by project"
	if len(v.projNames) < 2 {
		tip = "Filter sessions by operator"
	}
	if label != "" {
		w, border, color, tip = min(textW(label, 12, false)+50, filterMaxW), "$accent", "$accent", "Filtered to "+label
	}
	b := caution.Panel().W(w).H(26).Bg("$panelAlt").Radius(6).Border(border, 1).Tip(tip).PopMenu(items...).
		Kids(icon(icFilter, 13, color).Anchor(caution.A{Left: px(8), CenterY: px(0)}))
	if label != "" {
		b.Add(caution.Label(label).FontSize(12).Color("$inkDim").SingleLine().
			Anchor(caution.A{Left: px(28), Right: px(10), CenterY: px(0)}))
	}
	if s.row == nil {
		s.row = caution.HStack().Align("center")
	}
	if right {
		s.row.Clear().Kids(caution.Panel().Fill(1), b)
	} else {
		s.row.Clear().Kids(b, caution.Panel().Fill(1))
	}
	s.key = key
	return s.row
}
