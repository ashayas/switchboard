package main

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"
)

const (
	guidePath = "guide/entries.txt"
	shiftBy   = 30
)

func guideFile(header int, vogon, babel bool) string {
	var b strings.Builder
	for i := 1; i <= header; i++ {
		fmt.Fprintf(&b, "header %d: Don't Panic.\n", i)
	}
	for i := 1; i <= 70; i++ {
		fmt.Fprintf(&b, "entry %d: Mostly harmless.\n", i)
		if i == 50 && vogon {
			b.WriteString(yAfter + "\n")
		}
		if i == 60 && babel {
			b.WriteString(xAfter + "\n")
		}
	}
	return b.String()
}

const (
	yAfter = "func Vogon() int { return 42 }"
	xAfter = "func Babel() int { return 42 }"
)

func insertAt(dir string, after, at int, text string) Entry {
	lines := []diffLine{
		{kind: ' ', old: at - 1, new: at - 1, text: fmt.Sprintf("entry %d: Mostly harmless.", after)},
		{kind: '+', new: at, text: text},
		{kind: ' ', old: at, new: at + 1, text: fmt.Sprintf("entry %d: Mostly harmless.", after+1)},
	}
	return Entry{Kind: EntryTool, Tool: "Edit", Rev: 1, Diff: []fileDiff{editFile(filepath.Join(dir, guidePath), lines)}}
}

func shiftedGuide(t *testing.T) (*Hub, *Agent, string) {
	t.Helper()
	dir := testRepo(t)
	os.MkdirAll(filepath.Join(dir, "guide"), 0o755)
	write := func(body string) {
		if err := os.WriteFile(filepath.Join(dir, guidePath), []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	write(guideFile(0, false, false))
	h := newHub(map[string]string{"claude": "/usr/bin/false"}, filepath.Join(settledDir(t), "state.json"))
	zaphod := wallSession(t, h, Meta{Title: "Zaphod", Cwd: dir, Repo: dir})
	zaphod.Meta.Checkpoints = []string{mustCheckpoint(t, dir, zaphod.Meta.ID)}
	var header []diffLine
	for i := 1; i <= shiftBy; i++ {
		header = append(header, diffLine{kind: '+', new: i, text: fmt.Sprintf("header %d: Don't Panic.", i)})
	}
	zaphod.Entries = []Entry{
		{Kind: EntryUser, Text: "Add Vogon."},
		insertAt(dir, 50, 51, yAfter),
		{Kind: EntryUser, Text: "Add Babel."},
		insertAt(dir, 60, 62, xAfter),
		{Kind: EntryUser, Text: "Add the header."},
		{Kind: EntryTool, Tool: "Edit", Rev: 1, Diff: []fileDiff{editFile(filepath.Join(dir, guidePath), header)}},
	}
	write(guideFile(0, true, true))
	return h, zaphod, dir
}

func hunkWith(t *testing.T, lines []diffLine, text string) (int, int) {
	t.Helper()
	for i, l := range lines {
		if l.kind == '@' {
			end := i + 1
			for end < len(lines) && lines[end].kind != '@' {
				end++
			}
			if slices.ContainsFunc(lines[i:end], func(l diffLine) bool { return l.kind == '+' && l.text == text }) {
				return i, end - 1
			}
		}
	}
	t.Fatalf("no hunk adds %q", text)
	return 0, 0
}

func TestAConversationMarkFollowsItsHunkWhenLinesShift(t *testing.T) {
	h, zaphod, dir := shiftedGuide(t)
	c := h.computeFor(zaphod)
	lo, hi := hunkWith(t, c.files[0].lines, yAfter)
	talk, err := h.StartTalk(zaphod, "Critique", "", guidePath, c.files[0].lines[lo:hi+1])
	if err != nil {
		t.Fatal(err)
	}
	os.WriteFile(filepath.Join(dir, guidePath), []byte(guideFile(shiftBy, true, true)), 0o644)
	c = h.computeFor(zaphod)
	lines := c.files[0].lines
	ylo, yhi := hunkWith(t, lines, yAfter)
	xlo, xhi := hunkWith(t, lines, xAfter)
	if got := talksOn(h, zaphod, guidePath, lines, ylo, yhi); !slices.Contains(got, talk) {
		t.Fatal("the Vogon hunk lost its conversation after lines moved")
	}
	if got := talksOn(h, zaphod, guidePath, lines, xlo, xhi); slices.Contains(got, talk) {
		t.Fatal("the Babel hunk took the Vogon conversation after lines moved")
	}
	hlo, hhi := hunkWith(t, lines, "header 1: Don't Panic.")
	if got := talksOn(h, zaphod, guidePath, lines, hlo, hhi); slices.Contains(got, talk) {
		t.Fatal("the header hunk took the Vogon conversation")
	}
	if got := talksOnEdit(h, zaphod, zaphod.Entries, 3, zaphod.Entries[3].Diff[0]); slices.Contains(got, talk) {
		t.Fatal("the Babel edit claims the Vogon conversation")
	}
	if got := talksOnEdit(h, zaphod, zaphod.Entries, 1, zaphod.Entries[1].Diff[0]); !slices.Contains(got, talk) {
		t.Fatal("the Vogon edit, made before the header moved it, lost its conversation")
	}
}

func TestTheRequestBehindAShiftedHunkIsTheEditThatMadeIt(t *testing.T) {
	h, zaphod, dir := shiftedGuide(t)
	os.WriteFile(filepath.Join(dir, guidePath), []byte(guideFile(shiftBy, true, true)), 0o644)
	c := h.computeFor(zaphod)
	lo, hi := hunkWith(t, c.files[0].lines, yAfter)
	talk, err := h.StartTalk(zaphod, "Explain", "", guidePath, c.files[0].lines[lo:hi+1])
	if err != nil {
		t.Fatal(err)
	}
	if p := firstPrompt(t, talk); !strings.Contains(p, "Add Vogon.") || strings.Contains(p, "Add Babel.") || strings.Contains(p, "Add the header.") {
		t.Fatalf("the prompt quotes the wrong request:\n%s", p)
	}
}

func TestDismissedNotesArePlacedWithoutHoldingTheSessionLock(t *testing.T) {
	h, zaphod, dir := driveSession(t, "Zaphod")
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 10.0, "note", minutesWhy))
	zaphod.DismissNote(onlyNote(t, zaphod).ID)
	c := computeChanges("", dir, zaphod.Snapshot().Meta.Checkpoints, changeLimits)

	real, err := exec.LookPath("git")
	if err != nil {
		t.Fatal(err)
	}
	bin, mark := t.TempDir(), filepath.Join(t.TempDir(), "in-git")
	script := "#!/bin/sh\ntouch '" + mark + "'\nsleep 0.3\n'" + real + "' \"$@\"\ns=$?\nrm -f '" + mark + "'\nexit $s\n"
	if err := os.WriteFile(filepath.Join(bin, "git"), []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", bin+string(os.PathListSeparator)+os.Getenv("PATH"))
	inGit := func() bool { _, err := os.Stat(mark); return err == nil }

	done := make(chan struct{})
	go func() {
		h.settleNotes(zaphod, nil, c)
		close(done)
	}()
	sawGit, blocked := false, false
	for running := true; running; {
		select {
		case <-done:
			running = false
		case <-time.After(10 * time.Millisecond):
			if !inGit() {
				continue
			}
			sawGit = true
			if zaphod.mu.TryLock() {
				zaphod.mu.Unlock()
			} else if inGit() {
				blocked = true
			}
		}
	}
	if !sawGit {
		t.Fatal("placing the dismissed note ran no git")
	}
	if blocked {
		t.Fatal("git ran while the session lock was held")
	}
}

func TestAPathInsideADeletedFolderResolves(t *testing.T) {
	_, zaphod, dir := driveSession(t, "Zaphod")
	link := filepath.Join(t.TempDir(), "heart-of-gold")
	if err := os.Symlink(dir, link); err != nil {
		t.Fatal(err)
	}
	if err := os.RemoveAll(filepath.Join(dir, "src")); err != nil {
		t.Fatal(err)
	}
	mustAnnotate(t, zaphod, noteArgs("path", filepath.Join(link, drivePath), "side", "old", "start", 10.0, "note", "The drive moved to Magrathea."))
	if n := onlyNote(t, zaphod); n.Path != drivePath {
		t.Fatalf("path %q", n.Path)
	}
}

func TestATalkOnAHunkPastTheShownRowsOfALongEditFindsThatEdit(t *testing.T) {
	dir := testRepo(t)
	os.MkdirAll(filepath.Join(dir, "guide"), 0o755)
	os.WriteFile(filepath.Join(dir, guidePath), []byte(guideFile(0, false, false)), 0o644)
	h := newHub(map[string]string{"claude": "/usr/bin/false"}, filepath.Join(settledDir(t), "state.json"))
	zaphod := wallSession(t, h, Meta{Title: "Zaphod", Cwd: dir, Repo: dir})
	zaphod.Meta.Checkpoints = []string{mustCheckpoint(t, dir, zaphod.Meta.ID)}
	header := []any{" entry 1: Mostly harmless."}
	for i := 1; i <= 25; i++ {
		header = append(header, fmt.Sprintf("+header %d: Don't Panic.", i))
	}
	edit := claudePatchDiff(map[string]any{"filePath": filepath.Join(dir, guidePath), "structuredPatch": []any{
		map[string]any{"oldStart": 1.0, "oldLines": 1.0, "newStart": 1.0, "newLines": 26.0, "lines": header},
		map[string]any{"oldStart": 50.0, "oldLines": 2.0, "newStart": 75.0, "newLines": 3.0,
			"lines": []any{" entry 50: Mostly harmless.", "+" + yAfter, " entry 51: Mostly harmless."}},
	}})
	if len(edit[0].lines) > inlineDiffMax+1 {
		t.Fatalf("the shown rows were not cut: %d", len(edit[0].lines))
	}
	zaphod.Entries = []Entry{
		{Kind: EntryUser, Text: "Add the header and Vogon."},
		{Kind: EntryTool, Tool: "Edit", Rev: 1, Diff: edit},
		{Kind: EntryUser, Text: "Now the towels."},
	}
	var b strings.Builder
	for i := 1; i <= 25; i++ {
		fmt.Fprintf(&b, "header %d: Don't Panic.\n", i)
	}
	os.WriteFile(filepath.Join(dir, guidePath), []byte(b.String()+guideFile(0, true, false)), 0o644)
	c := h.computeFor(zaphod)
	lo, hi := hunkWith(t, c.files[0].lines, yAfter)
	talk, err := h.StartTalk(zaphod, "Critique", "", guidePath, c.files[0].lines[lo:hi+1])
	if err != nil {
		t.Fatal(err)
	}
	if p := firstPrompt(t, talk); !strings.Contains(p, "Add the header and Vogon.") {
		t.Fatalf("the long edit's request is missing:\n%s", p)
	}
	if got := talksOnEdit(h, zaphod, zaphod.Entries, 1, zaphod.Entries[1].Diff[0]); !slices.Contains(got, talk) {
		t.Fatal("the long edit lost the conversation on its hunk past the shown rows")
	}
}
