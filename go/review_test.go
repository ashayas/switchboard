package main

import (
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestANoteSurvivesAnEditAboveItWhileTheDiffIsBeingRead(t *testing.T) {
	h, zaphod, dir := driveSession(t, "Zaphod")
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 10.0, "note", minutesWhy))
	snap := computeChanges("", dir, zaphod.Snapshot().Meta.Checkpoints, changeLimits)
	writeDrive(t, dir, strings.Replace(driveAfter, "import \"time\"\n", "import \"time\"\n\nvar Towel = 42\n", 1))

	c := h.settleNotes(zaphod, zaphod.Snapshot().Meta.Notes, snap)
	if len(c.notes) != 1 || c.notes[0].at != 10 {
		t.Fatalf("placed against the snapshot: %+v", c.notes)
	}
	onlyNote(t, zaphod)
}

func TestAnInlineEditThatOnlyAddsABraceDoesNotShowTheNote(t *testing.T) {
	_, _, dir, c := annotatedDrive(t, noteArgs("path", drivePath, "start", 9.0, "end", 11.0, "note", minutesWhy))
	brace := []fileDiff{editFile(filepath.Join(dir, drivePath), []diffLine{{kind: ' ', new: 30, text: "func Towel() {"}, {kind: '+', new: 31, text: "}"}})}
	if _, spots, _ := inlineSpots(brace, c.notes); len(spots) != 0 {
		t.Fatalf("a note showed on an edit that only adds }: %+v", spots)
	}
	blank := []fileDiff{editFile(filepath.Join(dir, drivePath), []diffLine{{kind: ' ', new: 9, text: "func Jump(cfg Config) time.Duration {"}, {kind: '+', new: 10, text: ""}})}
	if _, spots, _ := inlineSpots(blank, c.notes); len(spots) != 0 {
		t.Fatalf("a note showed on an edit that shares only its context line: %+v", spots)
	}
}

func TestConversationsAndRequestsMatchRealRangesNotLooseText(t *testing.T) {
	h, zaphod, dir, c := talkSetup(t)
	towel := []diffLine{{kind: '@', text: "@@ -40,2 +40,4 @@"}, {kind: ' ', old: 40, new: 40, text: "func Towel() {"}, {kind: '+', new: 41, text: ""}, {kind: '+', new: 42, text: "}"}, {kind: ' ', old: 41, new: 43, text: ""}}
	zaphod.Entries = append(zaphod.Entries,
		Entry{Kind: EntryUser, Text: "Add a Towel function."},
		Entry{Kind: EntryTool, Tool: "Edit", Rev: 1, Diff: []fileDiff{editFile(filepath.Join(dir, drivePath), towel)}})
	blankHunk := []diffLine{{kind: '@', text: "@@ -1,1 +1,2 @@"}, {kind: '+', new: 1, text: ""}, {kind: '+', new: 2, text: "}"}}
	talk, err := h.StartTalk(zaphod, "Critique", "", drivePath, blankHunk)
	if err != nil {
		t.Fatal(err)
	}
	if p := firstPrompt(t, talk); strings.Contains(p, "Add a Towel function.") || strings.Contains(p, "Fix the timeout.") || strings.Contains(p, minutesWhy) {
		t.Fatalf("an unrelated request or note was tied to the hunk:\n%s", p)
	}
	if got := talksOn(h, zaphod, drivePath, c.files[0].lines, 0, len(c.files[0].lines)-1); slices.Contains(got, talk) {
		t.Fatal("the drive hunk claims a conversation about other lines")
	}
	edit := len(zaphod.Entries) - 1
	if got := talksOnEdit(h, zaphod, zaphod.Entries, edit, zaphod.Entries[edit].Diff[0]); slices.Contains(got, talk) {
		t.Fatal("the Towel edit claims a conversation about lines 1-2")
	}
	drive, err := h.StartTalk(zaphod, "Explain", "", drivePath, c.files[0].lines)
	if err != nil {
		t.Fatal(err)
	}
	if got := talksOn(h, zaphod, drivePath, c.files[0].lines, 0, len(c.files[0].lines)-1); !slices.Contains(got, drive) {
		t.Fatal("the drive hunk lost its own conversation")
	}
	if got := talksOnEdit(h, zaphod, zaphod.Entries, edit, zaphod.Entries[edit].Diff[0]); slices.Contains(got, drive) {
		t.Fatal("the Towel edit claims the drive conversation")
	}
}

func TestADiffTooLargeToShowKeepsItsNotesHidden(t *testing.T) {
	h, zaphod, _ := driveSession(t, "Zaphod")
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 10.0, "note", minutesWhy))
	c := computeChanges("", zaphod.Snapshot().Meta.Cwd, zaphod.Snapshot().Meta.Checkpoints, changeLimits)
	for i := range c.files {
		c.files[i].tooLarge, c.files[i].lines = true, nil
	}
	if got := h.settleNotes(zaphod, zaphod.Snapshot().Meta.Notes, c); len(got.notes) != 0 {
		t.Fatalf("a too-large diff shows notes: %+v", got.notes)
	}
	onlyNote(t, zaphod)
	c = computeChanges("", zaphod.Snapshot().Meta.Cwd, zaphod.Snapshot().Meta.Checkpoints, diffLimits{fileLines: 2, totalLines: 2, lineBytes: 2000})
	h.settleNotes(zaphod, zaphod.Snapshot().Meta.Notes, c)
	onlyNote(t, zaphod)
}

func TestAClaudeConversationCannotWriteThroughBashOrOtherServers(t *testing.T) {
	h, zaphod, _, c := talkSetup(t)
	zaphod.Meta.Provider = ""
	talk, err := h.StartTalk(zaphod, "Critique", "", drivePath, c.files[0].lines)
	if err != nil {
		t.Fatal(err)
	}
	m := talk.Snapshot().Meta
	args := strings.Join(claudeArgs(m, cleanLaunch(t, h.sessionMCPArgsFor(talk, "http://x/mcp/t"))), " ")
	for _, want := range []string{"--strict-mcp-config", "--disallowedTools Bash,Edit,MultiEdit,Write,NotebookEdit,ExitPlanMode"} {
		if !strings.Contains(args, want) {
			t.Errorf("claude args lack %q: %s", want, args)
		}
	}
	if args := strings.Join(claudeArgs(zaphod.Snapshot().Meta, nil), " "); strings.Contains(args, "--strict-mcp-config") || strings.Contains(args, "disallowedTools") {
		t.Errorf("an ordinary session is restricted: %s", args)
	}
	talk.mu.Lock()
	talk.ask(&Pending{ReqID: "towel", Tool: "Bash", Input: map[string]any{"command": "echo 42 > towel.txt"}})
	talk.ask(&Pending{ReqID: "question", Tool: "AskUserQuestion", Questions: []Question{{Question: "Tea?"}}})
	pending := slices.Clone(talk.Pending)
	talk.mu.Unlock()
	if len(pending) != 1 || pending[0].ReqID != "question" {
		t.Fatalf("a conversation's permission prompt reached the user: %+v", pending)
	}
}

func TestANoteRangeIsTrimmedToTheChangeAndCapped(t *testing.T) {
	_, zaphod, dir := driveSession(t, "Zaphod")
	out := mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 1.0, "end", 11.0, "note", minutesWhy))
	n := onlyNote(t, zaphod)
	if n.Start != 8 || len(n.Lines) != 4 || !slices.Equal(n.Changed, []int{2}) || !strings.Contains(out, ":8-11") {
		t.Fatalf("stored %d lines from %d, changed %v, reply %q", len(n.Lines), n.Start, n.Changed, out)
	}
	var big strings.Builder
	big.WriteString(driveAfter)
	for i := range 60 {
		big.WriteString("var Towel" + strings.Repeat("x", i) + " = 42\n")
	}
	writeDrive(t, dir, big.String())
	if _, err := zaphod.Annotate(noteArgs("path", drivePath, "start", 12.0, "end", 72.0, "note", minutesWhy)); err == nil || !strings.Contains(err.Error(), "lines") {
		t.Fatalf("a 61-line note: %v", err)
	}
}

func TestADismissedNoteCannotBeWrittenAgain(t *testing.T) {
	h, zaphod, _ := driveSession(t, "Zaphod")
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 10.0, "note", minutesWhy))
	id := onlyNote(t, zaphod).ID
	zaphod.DismissNote(id)
	if _, err := zaphod.Annotate(noteArgs("path", drivePath, "start", 9.0, "end", 10.0, "note", "Really, minutes.")); err == nil || !strings.Contains(err.Error(), "dismissed") {
		t.Fatalf("rewrite of a dismissed range: %v", err)
	}
	if _, err := zaphod.Annotate(noteArgs("action", "replace", "id", id, "note", "Really, minutes.")); err == nil || !strings.Contains(err.Error(), "dismissed") {
		t.Fatalf("replace of a dismissed note: %v", err)
	}
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "side", "old", "start", 10.0, "note", "Seconds were 60 times too short."))
	again := newHub(map[string]string{}, h.path)
	if a := again.agentByID(zaphod.Meta.ID); a == nil || len(a.Meta.Dismissed) != 1 {
		t.Fatal("the dismissal was not saved")
	}
}
