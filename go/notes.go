package main

import (
	"errors"
	"fmt"
	"slices"
	"strings"
	"switchboard/repo"
	"unicode/utf8"
)

type Note struct {
	ID      string   `json:"id"`
	Path    string   `json:"path"`
	Side    string   `json:"side"`
	Start   int      `json:"start"`
	Lines   []string `json:"lines"`
	Changed []int    `json:"changed,omitempty"`
	Text    string   `json:"text"`
}

func (n Note) end() int { return n.Start + len(n.Lines) - 1 }

type About struct {
	Session string   `json:"session"`
	Role    string   `json:"role"`
	Path    string   `json:"path"`
	New     [2]int   `json:"new,omitzero"`
	Old     [2]int   `json:"old,omitzero"`
	Rows    []string `json:"rows,omitempty"`
	Pos     int      `json:"pos,omitempty"`
}

const (
	noteMax          = 400
	noteMargin       = 2
	noteMaxLines     = 40
	annotateTool     = "annotate"
	annotateToolFull = "mcp__switchboard__" + annotateTool
)

const annotateWhy = "Note only a non-obvious why: the reason behind a choice a reviewer would otherwise question. " +
	"Never describe what the code does; the diff already shows that. Most changes need no note."

const notesPrompt = "Switchboard shows the user a diff of what you changed, and the annotate tool attaches notes to it. " + annotateWhy

var annotateToolDef = map[string]any{
	"name": annotateTool,
	"description": "Attach a short note to lines you changed in this session. Switchboard shows it beside the diff while the change is reviewed; it is not written to the files. " +
		annotateWhy + " " +
		"A note disappears by itself when the lines under it change, so annotate the final code. " +
		"action write adds a note on path, lines start to end. side new means the lines as they are now; side old means lines you removed, numbered as they were. " +
		"replace changes the text of note id, and its lines when path is given. delete removes note id. list shows this session's notes with their ids. " +
		fmt.Sprintf("A note is at most %d characters.", noteMax),
	"inputSchema": obj(map[string]any{
		"action": map[string]any{"type": "string", "enum": []string{"write", "replace", "delete", "list"}, "description": "Leave out for write."},
		"id":     strProp("The note's id, for replace and delete."),
		"path":   strProp("The file, absolute or relative to your folder."),
		"side":   map[string]any{"type": "string", "enum": []string{"new", "old"}, "description": "new for lines as they are now, old for removed lines. Leave out for new."},
		"start":  map[string]any{"type": "integer", "description": "First line of the range, from 1."},
		"end":    map[string]any{"type": "integer", "description": "Last line of the range. Leave out for one line."},
		"note":   strProp("Why, in one or two sentences."),
	}),
}

func (a *Agent) Annotate(args map[string]any) (string, error) {
	str := func(k string) string { s, _ := args[k].(string); return strings.TrimSpace(s) }
	action := str("action")
	switch action {
	case "", "write":
		text, err := noteText(str("note"))
		if err != nil {
			return "", err
		}
		n, err := a.anchorNote(str("path"), str("side"), intArg(args["start"]), intArg(args["end"]))
		if err != nil {
			return "", err
		}
		n.ID, n.Text = newID()[:8], text
		a.editNotes(func(ns []Note) []Note { return append(ns, n) })
		return fmt.Sprintf("noted %s on %s:%s", n.ID, n.Path, noteRange(n)), nil
	case "replace":
		id := str("id")
		if a.dismissed(id) {
			return "", fmt.Errorf("the user dismissed note %s; do not write it again", id)
		}
		old, ok := a.findNote(id)
		if !ok {
			return "", fmt.Errorf("this session has no note %q; list shows its notes", id)
		}
		text, err := noteText(str("note"))
		if err != nil {
			return "", err
		}
		n := old
		if str("path") != "" {
			if n, err = a.anchorNote(str("path"), str("side"), intArg(args["start"]), intArg(args["end"])); err != nil {
				return "", err
			}
		}
		n.ID, n.Text = id, text
		a.editNotes(func(ns []Note) []Note {
			for i := range ns {
				if ns[i].ID == id {
					ns[i] = n
				}
			}
			return ns
		})
		return fmt.Sprintf("replaced %s on %s:%s", id, n.Path, noteRange(n)), nil
	case "delete":
		id := str("id")
		if a.dismissed(id) {
			return "", fmt.Errorf("the user already dismissed note %s", id)
		}
		if _, ok := a.findNote(id); !ok {
			return "", fmt.Errorf("this session has no note %q; list shows its notes", id)
		}
		a.dropNotes(id)
		return "deleted " + id, nil
	case "list":
		notes := a.Snapshot().Meta.Notes
		if len(notes) == 0 {
			return "This session has no notes.", nil
		}
		var b strings.Builder
		for _, n := range notes {
			fmt.Fprintf(&b, "%s %s:%s (%s): %s\n", n.ID, n.Path, noteRange(n), n.Side, n.Text)
		}
		return b.String(), nil
	}
	return "", fmt.Errorf("unknown action %q; use write, replace, delete or list", action)
}

func noteRange(n Note) string {
	if len(n.Lines) <= 1 {
		return fmt.Sprint(n.Start)
	}
	return fmt.Sprintf("%d-%d", n.Start, n.end())
}

func intArg(v any) int {
	switch n := v.(type) {
	case float64:
		return int(n)
	case int:
		return n
	}
	return 0
}

func noteText(s string) (string, error) {
	if s == "" {
		return "", errors.New("note is empty; write why the change is the way it is")
	}
	if n := utf8.RuneCountInString(s); n > noteMax {
		return "", fmt.Errorf("note is %d characters and the limit is %d; keep only the reason", n, noteMax)
	}
	return s, nil
}

func (a *Agent) findNote(id string) (Note, bool) {
	a.mu.Lock()
	defer a.mu.Unlock()
	for _, n := range a.Meta.Notes {
		if n.ID == id {
			return n, true
		}
	}
	return Note{}, false
}

func (a *Agent) editNotes(fn func([]Note) []Note) {
	a.mu.Lock()
	a.Meta.Notes = fn(slices.Clone(a.Meta.Notes))
	a.mu.Unlock()
	a.hub.save()
	a.hub.refreshChanges(a)
}

func (a *Agent) DismissNote(id string) {
	a.mu.Lock()
	for _, n := range a.Meta.Notes {
		if n.ID == id {
			a.Meta.Dismissed = append(slices.Clone(a.Meta.Dismissed), n)
		}
	}
	a.mu.Unlock()
	a.dropNotes(id)
}

func (a *Agent) dismissed(id string) bool {
	a.mu.Lock()
	defer a.mu.Unlock()
	return slices.ContainsFunc(a.Meta.Dismissed, func(n Note) bool { return n.ID == id })
}

func (a *Agent) dropNotes(ids ...string) {
	a.editNotes(func(ns []Note) []Note {
		return slices.DeleteFunc(ns, func(n Note) bool { return slices.Contains(ids, n.ID) })
	})
}

func (a *Agent) anchorNote(path, side string, start, end int) (Note, error) {
	switch side {
	case "":
		side = "new"
	case "new", "old":
	default:
		return Note{}, fmt.Errorf("side %q is neither new nor old", side)
	}
	if path == "" {
		return Note{}, errors.New("path is missing")
	}
	if end == 0 {
		end = start
	}
	if start < 1 || end < start {
		return Note{}, fmt.Errorf("lines %d-%d are not a range; start is from 1 and end is not before start", start, end)
	}
	a.mu.Lock()
	on, dir, cps, dismissed := a.Meta.Host, a.Meta.Cwd, slices.Clone(a.Meta.Checkpoints), a.Meta.Dismissed
	a.mu.Unlock()
	c := computeChanges(on, dir, cps, changeLimits)
	switch {
	case c.noGit:
		return Note{}, errors.New("this folder is not in a git repository, so Switchboard has no diff to annotate")
	case c.err != "":
		return Note{}, errors.New("Switchboard could not read the diff: " + c.err)
	case c.base == "":
		return Note{}, errors.New("Switchboard has no checkpoint for this session yet, so it has no diff to annotate")
	}
	fd, ok := c.find(diffPaths(c.top, dir, path), side)
	if !ok {
		return Note{}, fmt.Errorf("%s is not in this session's diff; annotate only lines this session changed", path)
	}
	if fd.binary || fd.tooLarge {
		return Note{}, fmt.Errorf("%s is too large or binary for Switchboard to show, so a note on it is not shown", fd.path)
	}
	src, err := c.source(fd, side)
	if err != nil {
		return Note{}, err
	}
	if end > len(src) {
		return Note{}, fmt.Errorf("lines %d-%d run past the end of %s, which has %d lines on side %s", start, end, fd.path, len(src), side)
	}
	changed := changedLines(fd, side, start, end)
	if len(changed) == 0 {
		verb := "added or changed"
		if side == "old" {
			verb = "removed"
		}
		return Note{}, fmt.Errorf("lines %d-%d of %s hold no line this session %s; annotate only lines this session changed", start, end, fd.path, verb)
	}
	lo, hi := max(start, changed[0]-noteMargin), min(end, changed[len(changed)-1]+noteMargin)
	if hi-lo+1 > noteMaxLines {
		return Note{}, fmt.Errorf("lines %d-%d hold changes over %d lines and a note covers at most %d lines; annotate only the lines the reason is about", start, end, hi-lo+1, noteMaxLines)
	}
	for _, d := range dismissed {
		if d.Path != fd.path || d.Side != side {
			continue
		}
		if at := locate(src, d); at > 0 && at <= hi && at+len(d.Lines)-1 >= lo {
			return Note{}, fmt.Errorf("the user dismissed a note on lines %d-%d of %s; do not annotate these lines again", at, at+len(d.Lines)-1, fd.path)
		}
	}
	n := Note{Path: fd.path, Side: side, Start: lo, Lines: slices.Clone(src[lo-1 : hi])}
	for _, no := range changed {
		n.Changed = append(n.Changed, no-lo)
	}
	return n, nil
}

func (c changes) find(paths []string, side string) (fileDiff, bool) {
	for _, p := range paths {
		for _, fd := range c.files {
			if fd.path == p || side == "old" && fd.oldPath == p {
				return fd, true
			}
		}
	}
	return fileDiff{}, false
}

func (c changes) source(fd fileDiff, side string) ([]string, error) {
	if side == "old" {
		if fd.status == 'A' {
			return nil, fmt.Errorf("%s is new in this session, so it has no old side", fd.path)
		}
		p := fd.path
		if fd.oldPath != "" {
			p = fd.oldPath
		}
		out, err := opsOn(c.on).Show(c.top, c.from+":"+p)
		if err != nil {
			return nil, fmt.Errorf("read the old %s: %w", p, err)
		}
		return splitLines(out), nil
	}
	if fd.status == 'D' {
		return nil, fmt.Errorf("%s was deleted; annotate its removed lines with side old", fd.path)
	}
	out, err := opsOn(c.on).Show(c.top, c.tree+":"+fd.path)
	if err != nil {
		return nil, fmt.Errorf("read %s: %w", fd.path, err)
	}
	return splitLines(out), nil
}

func changedLines(fd fileDiff, side string, start, end int) []int {
	var out []int
	for _, l := range fd.lines {
		switch {
		case side == "new" && l.kind == '+' && l.new >= start && l.new <= end:
			out = append(out, l.new)
		case side == "old" && l.kind == '-' && l.old >= start && l.old <= end:
			out = append(out, l.old)
		}
	}
	return out
}

func changedIn(fd fileDiff, side string, start, end int) bool {
	return len(changedLines(fd, side, start, end)) > 0
}

func realPath(p string) string { return repo.RealPath(p) }

func diffPaths(top, cwd, p string) []string { return repo.DiffPaths(top, cwd, p, realPath) }

type placedNote struct {
	Note
	at, last int
}

func placeNotes(notes []Note, c changes) (shown []placedNote, gone map[string]bool) {
	gone = map[string]bool{}
	srcs := map[[2]string][]string{}
	for _, n := range notes {
		fd, ok := c.find([]string{n.Path}, "new")
		if !ok {
			gone[n.ID] = true
			continue
		}
		if fd.binary || fd.tooLarge {
			continue
		}
		key := [2]string{fd.path, n.Side}
		src, seen := srcs[key]
		if !seen {
			src, _ = c.source(fd, n.Side)
			srcs[key] = src
		}
		at := locate(src, n)
		if at > 0 && !changedIn(fd, n.Side, at, at+len(n.Lines)-1) && fd.more > 0 {
			continue
		}
		if at == 0 || !changedIn(fd, n.Side, at, at+len(n.Lines)-1) {
			gone[n.ID] = true
			continue
		}
		shown = append(shown, placedNote{Note: n, at: at, last: at + len(n.Lines) - 1})
	}
	return shown, gone
}

func locate(src []string, n Note) int {
	matchAt := func(i int) bool {
		return i >= 0 && i+len(n.Lines) <= len(src) && slices.Equal(src[i:i+len(n.Lines)], n.Lines)
	}
	if len(n.Lines) == 0 {
		return 0
	}
	if matchAt(n.Start - 1) {
		return n.Start
	}
	best := 0
	for i := range src {
		if matchAt(i) && (best == 0 || dist(i+1, n.Start) < dist(best, n.Start)) {
			best = i + 1
		}
	}
	return best
}

func dist(a, b int) int { return max(a-b, b-a) }

func (h *Hub) settleNotes(a *Agent, read []Note, c changes) changes {
	if c.noGit || c.err != "" {
		return c
	}
	shown, gone := placeNotes(read, c)
	c.notes = shown
	a.mu.Lock()
	dismissed := a.Meta.Dismissed
	a.mu.Unlock()
	_, lapsed := placeNotes(dismissed, c)
	moved := map[string]int{}
	for _, p := range shown {
		if p.at != p.Start {
			moved[p.ID] = p.at
		}
	}
	was := map[string]Note{}
	for _, n := range read {
		was[n.ID] = n
	}
	a.mu.Lock()
	next, edited := make([]Note, 0, len(a.Meta.Notes)), false
	for _, n := range a.Meta.Notes {
		old, ok := was[n.ID]
		same := ok && old.Text == n.Text && old.Path == n.Path && old.Side == n.Side && old.Start == n.Start && slices.Equal(old.Lines, n.Lines)
		switch {
		case same && gone[n.ID]:
			edited = true
			continue
		case same && moved[n.ID] != 0:
			n.Start, edited = moved[n.ID], true
		}
		next = append(next, n)
	}
	if edited {
		a.Meta.Notes = next
	}
	if slices.ContainsFunc(a.Meta.Dismissed, func(n Note) bool { return lapsed[n.ID] }) {
		a.Meta.Dismissed = slices.DeleteFunc(slices.Clone(a.Meta.Dismissed), func(n Note) bool { return lapsed[n.ID] })
		edited = true
	}
	a.mu.Unlock()
	if edited {
		h.save()
	}
	return c
}
