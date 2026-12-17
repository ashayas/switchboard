package main

import (
	"os"
	"path/filepath"
	"slices"
	"strings"

	caution "github.com/nullentropy/caution"
)

var lastPickDir string

func startPickDir() string {
	if lastPickDir != "" {
		return lastPickDir
	}
	home, _ := os.UserHomeDir()
	if _, err := os.ReadDir(filepath.Join(home, "Downloads")); err == nil {
		return filepath.Join(home, "Downloads")
	}
	return home
}

func (v *View) pickFile(title, name string, save bool, done func(path string)) {
	dir := startPickDir()
	where := caution.Label("").FontSize(12).Mono().Color("$inkDim")
	list := caution.VStack().Gap(2).Align("stretch")
	errL := caution.Label("").FontSize(12).Color("$stFail")
	field := caution.TextField(name).Placeholder("File name")
	finish := func(path string) {
		lastPickDir = filepath.Dir(path)
		done(path)
	}
	row := func(glyph, label, ink string, pick func()) *caution.Node {
		r := caution.Panel().H(28).Radius(6)
		if glyph != "" {
			r.Add(icon(glyph, 14, "$inkFaint").Anchor(caution.A{Left: px(8), CenterY: px(0)}))
		}
		return r.Kids(
			caution.Label(label).FontSize(13).Color(ink).Anchor(caution.A{Left: px(30), CenterY: px(0)}),
			caution.Glass().HoverFill("$hover").Anchor(fill()).OnPick(func(_, _ float64, _ *caution.Node) { pick() }))
	}
	var show func(string)
	show = func(d string) {
		entries, err := os.ReadDir(d)
		dir = d
		errL.SetText("")
		where.SetText(d)
		list.Clear()
		if parent := filepath.Dir(d); parent != d {
			list.Add(row(icBack, "Up one folder", "$inkDim", func() { show(parent) }))
		}
		if err != nil {
			list.Add(caution.Label("Switchboard cannot open this folder: " + err.Error()).FontSize(12).Color("$stFail").Wrap())
			return
		}
		var folders, files []string
		for _, e := range entries {
			n := e.Name()
			if strings.HasPrefix(n, ".") {
				continue
			}
			if fi, err := os.Stat(filepath.Join(d, n)); err == nil && fi.IsDir() {
				folders = append(folders, n)
			} else if strings.EqualFold(filepath.Ext(n), ".json") {
				files = append(files, n)
			}
		}
		for _, n := range folders {
			list.Add(row(icFolder, n, "$ink", func() { show(filepath.Join(d, n)) }))
		}
		for _, n := range files {
			if save {
				list.Add(row("", n, "$inkDim", func() { field.SetValueNow(n) }))
			} else {
				list.Add(row("", n, "$ink", func() { finish(filepath.Join(d, n)) }))
			}
		}
		if len(folders)+len(files) == 0 {
			list.Add(caution.Label("No folders or .json files here.").FontSize(12).Color("$inkFaint").H(28))
		}
	}

	confirmed := ""
	saveHere := func(string) {
		n := strings.TrimSpace(valueOf(field))
		if n == "" {
			errL.SetText("Type a file name.")
			return
		}
		if filepath.Ext(n) == "" {
			n += ".json"
		}
		p := filepath.Join(dir, n)
		if _, err := os.Stat(p); err == nil && confirmed != p {
			confirmed = p
			errL.SetText(n + " already exists. Press Save again to replace it.")
			return
		}
		finish(p)
	}

	bottom := 64.0
	buttons := []*caution.Node{caution.Button("Cancel").OnClick(v.openSettings)}
	kids := []*caution.Node{where.Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16)})}
	if save {
		bottom = 108
		field.OnSubmit(saveHere)
		kids = append(kids, field.Anchor(caution.A{Left: px(20), Right: px(20), Bottom: px(64)}))
		buttons = append(buttons, caution.Button("Save").Primary().OnClick(func() { saveHere("") }))
	}
	kids = append(kids,
		caution.Scroll().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(40), Bottom: px(bottom)}).Kids(list),
		errL.Anchor(caution.A{Left: px(20), Right: px(200), Bottom: px(26)}),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(20)}).Kids(buttons...))
	v.showDialog(caution.Dialog(title).CardSize(560, 480).Kids(slices.Clip(kids)...))
	show(dir)
}
