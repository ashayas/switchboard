package main

import (
	"fmt"
	"strings"

	"switchboard/repo"
)

const (
	inlineDiffMax = 20
	diffContext   = 3
	lcsMaxCells   = 1 << 20
)

func splitLines(s string) []string {
	if s == "" {
		return nil
	}
	return strings.Split(strings.TrimSuffix(s, "\n"), "\n")
}

func lineDiff(old, new string, numbered bool) []diffLine {
	a, b := splitLines(old), splitLines(new)
	pre := 0
	for pre < len(a) && pre < len(b) && a[pre] == b[pre] {
		pre++
	}
	suf := 0
	for suf < len(a)-pre && suf < len(b)-pre && a[len(a)-1-suf] == b[len(b)-1-suf] {
		suf++
	}
	var out []diffLine
	o, n := 1, 1
	emit := func(kind byte, text string) {
		l := diffLine{kind: kind, text: repo.ClipBytes(text, changeLimits.lineBytes)}
		if numbered {
			switch kind {
			case '-':
				l.old = o
			case '+':
				l.new = n
			default:
				l.old, l.new = o, n
			}
		}
		if kind != '+' {
			o++
		}
		if kind != '-' {
			n++
		}
		out = append(out, l)
	}
	for _, s := range a[:pre] {
		emit(' ', s)
	}
	midA, midB := a[pre:len(a)-suf], b[pre:len(b)-suf]
	for _, op := range lcsOps(midA, midB) {
		emit(op.kind, op.text)
	}
	for _, s := range a[len(a)-suf:] {
		emit(' ', s)
	}
	return trimContext(out)
}

type lineOp struct {
	kind byte
	text string
}

func lcsOps(a, b []string) []lineOp {
	var ops []lineOp
	if len(a)*len(b) > lcsMaxCells {
		for _, s := range a {
			ops = append(ops, lineOp{'-', s})
		}
		for _, s := range b {
			ops = append(ops, lineOp{'+', s})
		}
		return ops
	}
	w := len(b) + 1
	t := make([]int32, (len(a)+1)*w)
	for i := len(a) - 1; i >= 0; i-- {
		for j := len(b) - 1; j >= 0; j-- {
			if a[i] == b[j] {
				t[i*w+j] = t[(i+1)*w+j+1] + 1
			} else {
				t[i*w+j] = max(t[(i+1)*w+j], t[i*w+j+1])
			}
		}
	}
	i, j := 0, 0
	for i < len(a) || j < len(b) {
		switch {
		case i < len(a) && j < len(b) && a[i] == b[j]:
			ops = append(ops, lineOp{' ', a[i]})
			i++
			j++
		case i < len(a) && (j == len(b) || t[(i+1)*w+j] >= t[i*w+j+1]):
			ops = append(ops, lineOp{'-', a[i]})
			i++
		default:
			ops = append(ops, lineOp{'+', b[j]})
			j++
		}
	}
	return ops
}

func trimContext(lines []diffLine) []diffLine {
	near := make([]bool, len(lines))
	for i, l := range lines {
		if l.kind == ' ' {
			continue
		}
		for k := max(0, i-diffContext); k <= min(len(lines)-1, i+diffContext); k++ {
			near[k] = true
		}
	}
	var out []diffLine
	gap := false
	for i, l := range lines {
		if !near[i] {
			gap = true
			continue
		}
		if gap {
			out = append(out, diffLine{kind: '@', text: "⋯"})
			gap = false
		}
		out = append(out, l)
	}
	if gap {
		out = append(out, diffLine{kind: '@', text: "⋯"})
	}
	return out
}

func allLines(kind byte, text string, numbered bool) []diffLine {
	var out []diffLine
	for i, s := range splitLines(text) {
		l := diffLine{kind: kind, text: repo.ClipBytes(s, changeLimits.lineBytes)}
		if numbered && kind == '+' {
			l.new = i + 1
		} else if numbered {
			l.old = i + 1
		}
		out = append(out, l)
	}
	return out
}

func editFile(path string, lines []diffLine) fileDiff {
	f := fileDiff{path: path}
	for _, l := range lines {
		switch l.kind {
		case '+':
			f.added++
		case '-':
			f.deleted++
		}
	}
	for _, l := range lines {
		if (l.kind == '+' || l.kind == '-') && len(f.changed) < changeLimits.fileLines {
			f.changed = append(f.changed, l)
		}
	}
	keep := min(len(lines), inlineDiffMax+1)
	f.lines, f.more = lines[:keep:keep], len(lines)-keep
	return f
}

func claudeEditDiff(name string, in map[string]any) []fileDiff {
	str := func(m map[string]any, k string) string { s, _ := m[k].(string); return s }
	path := str(in, "file_path")
	var lines []diffLine
	switch name {
	case "Edit":
		lines = lineDiff(str(in, "old_string"), str(in, "new_string"), false)
	case "MultiEdit":
		edits, _ := in["edits"].([]any)
		for i, e := range edits {
			em, _ := e.(map[string]any)
			if len(edits) > 1 {
				lines = append(lines, diffLine{kind: '@', text: fmt.Sprintf("Edit %d of %d", i+1, len(edits))})
			}
			lines = append(lines, lineDiff(str(em, "old_string"), str(em, "new_string"), false)...)
		}
	case "Write":
		lines = allLines('+', str(in, "content"), true)
	default:
		return nil
	}
	if path == "" {
		return nil
	}
	return []fileDiff{editFile(path, lines)}
}

func claudePatchDiff(res map[string]any) []fileDiff {
	path, _ := res["filePath"].(string)
	hunks, _ := res["structuredPatch"].([]any)
	if path == "" || len(hunks) == 0 {
		return nil
	}
	num := func(m map[string]any, k string) int { f, _ := m[k].(float64); return int(f) }
	var lines []diffLine
	for _, h := range hunks {
		hm, _ := h.(map[string]any)
		o, n := num(hm, "oldStart"), num(hm, "newStart")
		lines = append(lines, diffLine{kind: '@', text: fmt.Sprintf("@@ -%d,%d +%d,%d @@", o, num(hm, "oldLines"), n, num(hm, "newLines"))})
		body, _ := hm["lines"].([]any)
		for _, b := range body {
			s, _ := b.(string)
			if s == "" {
				continue
			}
			text := repo.ClipBytes(s[1:], changeLimits.lineBytes)
			switch s[0] {
			case '+':
				lines = append(lines, diffLine{kind: '+', new: n, text: text})
				n++
			case '-':
				lines = append(lines, diffLine{kind: '-', old: o, text: text})
				o++
			case ' ':
				lines = append(lines, diffLine{kind: ' ', old: o, new: n, text: text})
				o++
				n++
			case '\\':
				lines = append(lines, diffLine{kind: '\\', text: text})
			}
		}
	}
	return []fileDiff{editFile(path, lines)}
}

func codexChangeDiffs(changes []any) []fileDiff {
	var out []fileDiff
	for _, c := range changes {
		ch, _ := c.(map[string]any)
		path, _ := ch["path"].(string)
		diff, _ := ch["diff"].(string)
		kind, _ := ch["kind"].(string)
		if km, ok := ch["kind"].(map[string]any); ok {
			kind, _ = km["type"].(string)
		}
		if path == "" || diff == "" {
			continue
		}
		var lines []diffLine
		switch kind {
		case "add":
			lines = allLines('+', diff, true)
		case "delete":
			lines = allLines('-', diff, true)
		default:
			files := parsePatch(strings.NewReader("diff --git a/f b/f\n"+diff), changeLimits)
			if len(files) == 0 || len(files[0].lines) == 0 {
				continue
			}
			f := editFile(path, files[0].lines)
			f.added, f.deleted, f.more = files[0].added, files[0].deleted, f.more+files[0].more
			out = append(out, f)
			continue
		}
		out = append(out, editFile(path, lines))
	}
	return out
}

func geminiDiffs(call map[string]any) []fileDiff {
	var out []fileDiff
	items, _ := call["content"].([]any)
	for _, c := range items {
		cm, _ := c.(map[string]any)
		if cm["type"] != "diff" {
			continue
		}
		path, _ := cm["path"].(string)
		oldText, _ := cm["oldText"].(string)
		newText, _ := cm["newText"].(string)
		if path == "" {
			continue
		}
		out = append(out, editFile(path, lineDiff(oldText, newText, true)))
	}
	return out
}

func diffTotals(ds []fileDiff) (added, deleted int) {
	for _, d := range ds {
		added += d.added
		deleted += d.deleted
	}
	return added, deleted
}

func inlineLines(ds []fileDiff) ([]diffLine, bool) {
	var lines []diffLine
	more := false
	for _, d := range ds {
		if len(ds) > 1 {
			lines = append(lines, diffLine{kind: '@', text: shortPath(d.path)})
		}
		lines = append(lines, d.lines...)
		more = more || d.more > 0
	}
	if len(lines) > inlineDiffMax {
		return lines[:inlineDiffMax], true
	}
	return lines, more
}
