package main

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	caution "github.com/nullentropy/caution"
)

func TestNotesAreSavedWithTheSessionAndComeBackAfterARestart(t *testing.T) {
	path := filepath.Join(settledDir(t), "state.json")
	h := newHub(map[string]string{}, path)
	zaphod := wallSession(t, h, Meta{Title: "Zaphod", Cwd: t.TempDir()})
	zaphod.Meta.Notes = []Note{{ID: "n1", Path: "src/drive/improbability.go", Side: "new", Start: 10,
		Lines: []string{"\treturn time.Duration(cfg.JumpMinutes) * time.Minute"}, Text: "The config is in minutes, not seconds."}}
	h.save()

	again := newHub(map[string]string{}, path)
	got := again.Agents()
	if len(got) != 1 || len(got[0].Meta.Notes) != 1 {
		t.Fatalf("after a restart: %+v", got)
	}
	if n := got[0].Meta.Notes[0]; n.Text != "The config is in minutes, not seconds." || n.Start != 10 || n.Side != "new" || len(n.Lines) != 1 {
		t.Fatalf("note came back as %+v", n)
	}
}

func TestRemovingASessionDropsItsNotesAndCheckpoints(t *testing.T) {
	dir := testRepo(t)
	path := filepath.Join(settledDir(t), "state.json")
	h := newHub(map[string]string{}, path)
	zaphod := wallSession(t, h, Meta{Title: "Zaphod", Cwd: dir, Repo: dir})
	zaphod.Meta.Checkpoints = []string{mustCheckpoint(t, dir, zaphod.Meta.ID)}
	zaphod.Meta.Notes = []Note{{ID: "n1", Path: "magrathea/a.txt", Side: "new", Start: 1, Lines: []string{"fjords"}, Text: "Slartibartfast likes them."}}
	h.save()

	h.Remove(zaphod, false)
	if b := read(t, path); strings.Contains(b, "Slartibartfast") {
		t.Fatalf("the note outlived its session: %s", b)
	}
	if refs, _ := git(dir, nil, "for-each-ref", "refs/switchboard/"); refs != "" {
		t.Fatalf("checkpoints left behind: %s", refs)
	}
}

const driveBefore = "package drive\n\nimport \"time\"\n\ntype Config struct {\n\tJumpMinutes int\n}\n\nfunc Jump(cfg Config) time.Duration {\n\treturn time.Duration(cfg.JumpMinutes) * time.Second\n}\n"

var driveAfter = strings.Replace(driveBefore, "time.Second", "time.Minute", 1)

const drivePath = "src/drive/improbability.go"

func demoDriveEdit(path string) map[string]any {
	return map[string]any{"file_path": path,
		"old_string": "func Jump(cfg Config) time.Duration {\n\treturn time.Duration(cfg.JumpMinutes) * time.Second\n}",
		"new_string": "func Jump(cfg Config) time.Duration {\n\treturn time.Duration(cfg.JumpMinutes) * time.Minute\n}"}
}

func driveSession(t *testing.T, title string) (*Hub, *Agent, string) {
	t.Helper()
	dir := testRepo(t)
	os.MkdirAll(filepath.Join(dir, "src", "drive"), 0o755)
	os.WriteFile(filepath.Join(dir, drivePath), []byte(driveBefore), 0o644)
	h := newHub(map[string]string{}, filepath.Join(settledDir(t), "state.json"))
	a := wallSession(t, h, Meta{Title: title, Cwd: dir, Repo: dir})
	a.Meta.Checkpoints = []string{mustCheckpoint(t, dir, a.Meta.ID)}
	os.WriteFile(filepath.Join(dir, drivePath), []byte(driveAfter), 0o644)
	return h, a, dir
}

func noteArgs(kv ...any) map[string]any {
	m := map[string]any{}
	for i := 0; i+1 < len(kv); i += 2 {
		m[kv[i].(string)] = kv[i+1]
	}
	return m
}

func mustAnnotate(t *testing.T, a *Agent, args map[string]any) string {
	t.Helper()
	out, err := a.Annotate(args)
	if err != nil {
		t.Fatal(err)
	}
	return out
}

func onlyNote(t *testing.T, a *Agent) Note {
	t.Helper()
	notes := a.Snapshot().Meta.Notes
	if len(notes) != 1 {
		t.Fatalf("want one note, have %+v", notes)
	}
	return notes[0]
}

const minutesWhy = "The config field is in minutes; the Vogon spec says seconds but every caller passes minutes."

func TestAnAgentAnnotatesALineItChangedAndTheNoteIsSaved(t *testing.T) {
	h, zaphod, _ := driveSession(t, "Zaphod")
	out := mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 10.0, "end", 10.0, "note", minutesWhy))
	n := onlyNote(t, zaphod)
	if !strings.Contains(out, n.ID) {
		t.Errorf("the reply does not give the note's id: %q", out)
	}
	if n.Path != drivePath || n.Side != "new" || n.Start != 10 || n.Text != minutesWhy {
		t.Errorf("note: %+v", n)
	}
	if len(n.Lines) != 1 || n.Lines[0] != "\treturn time.Duration(cfg.JumpMinutes) * time.Minute" {
		t.Errorf("the note does not keep the text of its lines: %q", n.Lines)
	}
	if !strings.Contains(read(t, h.path), "every caller passes minutes") {
		t.Error("the note was not saved")
	}
}

func TestTheAnnotateToolRefusesLinesTheSessionDidNotChange(t *testing.T) {
	_, zaphod, _ := driveSession(t, "Zaphod")
	if _, err := zaphod.Annotate(noteArgs("path", drivePath, "start", 1.0, "end", 9.0, "note", minutesWhy)); err == nil || !strings.Contains(err.Error(), "changed") {
		t.Fatalf("unchanged lines: %v", err)
	}
	if _, err := zaphod.Annotate(noteArgs("path", "magrathea/a.txt", "start", 1.0, "note", minutesWhy)); err == nil || !strings.Contains(err.Error(), "diff") {
		t.Fatalf("a file outside the diff: %v", err)
	}
	if _, err := zaphod.Annotate(noteArgs("path", drivePath, "start", 10.0, "end", 99.0, "note", minutesWhy)); err == nil || !strings.Contains(err.Error(), "11 lines") {
		t.Fatalf("a range past the end: %v", err)
	}
	if len(zaphod.Snapshot().Meta.Notes) != 0 {
		t.Fatal("a refused note was kept")
	}
}

func TestARangeThatTouchesAChangedLineIsAccepted(t *testing.T) {
	_, zaphod, _ := driveSession(t, "Zaphod")
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 9.0, "end", 11.0, "note", minutesWhy))
	if n := onlyNote(t, zaphod); n.Start != 9 || len(n.Lines) != 3 || n.Lines[2] != "}" {
		t.Fatalf("note: %+v", n)
	}
}

func TestANoteOnRemovedLinesUsesTheOldSide(t *testing.T) {
	_, zaphod, _ := driveSession(t, "Zaphod")
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "side", "old", "start", 10.0, "note", "Seconds made every jump 60 times too short."))
	if n := onlyNote(t, zaphod); n.Side != "old" || n.Lines[0] != "\treturn time.Duration(cfg.JumpMinutes) * time.Second" {
		t.Fatalf("note: %+v", n)
	}
	if _, err := zaphod.Annotate(noteArgs("path", drivePath, "side", "old", "start", 9.0, "note", minutesWhy)); err == nil {
		t.Fatal("an unchanged old line was accepted")
	}
	if _, err := zaphod.Annotate(noteArgs("path", drivePath, "side", "sideways", "start", 10.0, "note", minutesWhy)); err == nil || !strings.Contains(err.Error(), "side") {
		t.Fatalf("an unknown side: %v", err)
	}
}

func TestTheAnnotateToolTakesAbsoluteAndFolderRelativePaths(t *testing.T) {
	_, zaphod, dir := driveSession(t, "Zaphod")
	mustAnnotate(t, zaphod, noteArgs("path", filepath.Join(dir, drivePath), "start", 10.0, "note", minutesWhy))
	zaphod.Meta.Cwd = filepath.Join(dir, "src")
	mustAnnotate(t, zaphod, noteArgs("path", "drive/improbability.go", "start", 10.0, "note", minutesWhy))
	for _, n := range zaphod.Snapshot().Meta.Notes {
		if n.Path != drivePath {
			t.Fatalf("note path %q", n.Path)
		}
	}
}

func TestNotesOverFourHundredCharactersAreRefused(t *testing.T) {
	_, zaphod, _ := driveSession(t, "Zaphod")
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 10.0, "note", strings.Repeat("é", 400)))
	if _, err := zaphod.Annotate(noteArgs("path", drivePath, "start", 10.0, "note", strings.Repeat("x", 401))); err == nil || !strings.Contains(err.Error(), "400") {
		t.Fatalf("401 characters: %v", err)
	}
	if _, err := zaphod.Annotate(noteArgs("path", drivePath, "start", 10.0, "note", "   ")); err == nil {
		t.Fatal("an empty note was accepted")
	}
	id := onlyNote(t, zaphod).ID
	if _, err := zaphod.Annotate(noteArgs("action", "replace", "id", id, "note", strings.Repeat("x", 401))); err == nil {
		t.Fatal("replace let a long note through")
	}
	if n := onlyNote(t, zaphod); n.Text != strings.Repeat("é", 400) {
		t.Fatalf("the refused replace changed the note: %q", n.Text)
	}
}

func TestReplaceDeleteAndListWorkOnTheSessionsOwnNotes(t *testing.T) {
	_, zaphod, _ := driveSession(t, "Zaphod")
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 10.0, "note", "Babel fish."))
	id := onlyNote(t, zaphod).ID

	mustAnnotate(t, zaphod, noteArgs("action", "replace", "id", id, "note", minutesWhy))
	if n := onlyNote(t, zaphod); n.ID != id || n.Text != minutesWhy || n.Start != 10 {
		t.Fatalf("after replace: %+v", n)
	}
	mustAnnotate(t, zaphod, noteArgs("action", "replace", "id", id, "path", drivePath, "start", 9.0, "end", 10.0, "note", minutesWhy))
	if n := onlyNote(t, zaphod); n.ID != id || n.Start != 9 || len(n.Lines) != 2 {
		t.Fatalf("replace with new lines: %+v", n)
	}
	if out := mustAnnotate(t, zaphod, noteArgs("action", "list")); !strings.Contains(out, id) || !strings.Contains(out, minutesWhy) || !strings.Contains(out, drivePath+":9-10") {
		t.Fatalf("list: %q", out)
	}
	mustAnnotate(t, zaphod, noteArgs("action", "delete", "id", id))
	if notes := zaphod.Snapshot().Meta.Notes; len(notes) != 0 {
		t.Fatalf("after delete: %+v", notes)
	}
	if out := mustAnnotate(t, zaphod, noteArgs("action", "list")); strings.Contains(out, id) {
		t.Fatalf("list after delete: %q", out)
	}
	if _, err := zaphod.Annotate(noteArgs("action", "fold")); err == nil {
		t.Fatal("an unknown action was accepted")
	}
}

func TestASessionCannotChangeAnotherSessionsNotes(t *testing.T) {
	h, zaphod, dir := driveSession(t, "Zaphod")
	writeDrive(t, dir, driveBefore)
	trillian := wallSession(t, h, Meta{Title: "Trillian", Cwd: dir, Repo: dir})
	trillian.Meta.Checkpoints = []string{mustCheckpoint(t, dir, trillian.Meta.ID)}
	writeDrive(t, dir, driveAfter)
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 10.0, "note", minutesWhy))
	id := onlyNote(t, zaphod).ID

	if _, err := trillian.Annotate(noteArgs("action", "replace", "id", id, "note", "Mostly harmless.")); err == nil {
		t.Fatal("trillian replaced zaphod's note")
	}
	if _, err := trillian.Annotate(noteArgs("action", "delete", "id", id)); err == nil {
		t.Fatal("trillian deleted zaphod's note")
	}
	if out := mustAnnotate(t, trillian, noteArgs("action", "list")); strings.Contains(out, id) {
		t.Fatalf("trillian lists zaphod's note: %q", out)
	}
	if n := onlyNote(t, zaphod); n.Text != minutesWhy {
		t.Fatalf("zaphod's note changed: %+v", n)
	}
	if len(trillian.Snapshot().Meta.Notes) != 0 {
		t.Fatal("trillian holds a note")
	}
}

func TestAFolderOutsideGitOrWithoutACheckpointCannotBeAnnotated(t *testing.T) {
	h := newHub(map[string]string{}, "")
	marvin := wallSession(t, h, Meta{Title: "Marvin", Cwd: t.TempDir()})
	if _, err := marvin.Annotate(noteArgs("path", "brain.txt", "start", 1.0, "note", "Life. Don't talk to me about life.")); err == nil || !strings.Contains(err.Error(), "git") {
		t.Fatalf("outside git: %v", err)
	}
	dir := testRepo(t)
	arthur := wallSession(t, h, Meta{Title: "Arthur", Cwd: dir, Repo: dir})
	os.WriteFile(filepath.Join(dir, "magrathea", "a.txt"), []byte("two"), 0o644)
	if _, err := arthur.Annotate(noteArgs("path", "magrathea/a.txt", "start", 1.0, "note", "Tea.")); err == nil || !strings.Contains(err.Error(), "checkpoint") {
		t.Fatalf("no checkpoint: %v", err)
	}
}

func TestSessionsGetTheAnnotateToolAndItAsksForTheWhyNeverTheWhat(t *testing.T) {
	_, zaphod, _ := driveSession(t, "Zaphod")
	m := &mcpServer{hub: zaphod.hub}
	res, err := m.dispatch(context.Background(), zaphod, rpcReq{ID: []byte("1"), Method: "tools/list"})
	if err != nil {
		t.Fatal(err)
	}
	var desc string
	for _, tool := range res.(map[string]any)["tools"].([]map[string]any) {
		if tool["name"] == "annotate" {
			desc = tool["description"].(string)
		}
	}
	if !strings.Contains(desc, "why") || !strings.Contains(desc, "Never describe what the code does") {
		t.Fatalf("description: %q", desc)
	}
	params, _ := json.Marshal(map[string]any{"name": "annotate", "arguments": noteArgs("path", drivePath, "start", 10.0, "note", minutesWhy)})
	out, err := m.dispatch(context.Background(), zaphod, rpcReq{ID: []byte("2"), Method: "tools/call", Params: params})
	if err != nil || out.(map[string]any)["isError"] != nil {
		t.Fatalf("call: %v %+v", err, out)
	}
	onlyNote(t, zaphod)
	if args := strings.Join(cleanLaunch(t, zaphod.hub.sessionMCPArgsFor(zaphod, "http://x/mcp/t")), " "); !strings.Contains(args, "mcp__switchboard__annotate") {
		t.Fatalf("claude would ask the user before every note: %s", args)
	}
}

func TestCodexAndGeminiSessionsGetTheSwitchboardServer(t *testing.T) {
	url := "http://127.0.0.1:42/mcp/towel"
	params := codexStartParams(Meta{Cwd: "/heart-of-gold", Mode: "default", Effort: "high"}, url)
	cfg, _ := params["config"].(map[string]any)
	servers, _ := cfg["mcp_servers"].(map[string]any)
	sb, _ := servers["switchboard"].(map[string]any)
	if sb["url"] != url || cfg["model_reasoning_effort"] != "high" {
		t.Fatalf("codex config: %+v", cfg)
	}
	if s, _ := cfg["developer_instructions"].(string); !strings.Contains(s, "annotate") {
		t.Fatalf("codex is not told about notes: %q", s)
	}
	if _, ok := codexStartParams(Meta{Cwd: "/heart-of-gold"}, "")["config"]; ok {
		t.Fatal("codex got a config with no server to point at")
	}

	if got := geminiServers(url, true); len(got) != 1 || got[0].(map[string]any)["url"] != url || got[0].(map[string]any)["type"] != "http" {
		t.Fatalf("gemini servers: %+v", got)
	}
	if got := geminiServers(url, false); len(got) != 0 {
		t.Fatalf("a gemini without http MCP would refuse the session: %+v", got)
	}
}

func writeDrive(t *testing.T, dir, body string) {
	t.Helper()
	if err := os.WriteFile(filepath.Join(dir, drivePath), []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
}

func TestANoteFollowsItsLinesWhenLinesAboveAreAdded(t *testing.T) {
	h, zaphod, dir := driveSession(t, "Zaphod")
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 9.0, "end", 10.0, "note", minutesWhy))
	writeDrive(t, dir, strings.Replace(driveAfter, "import \"time\"\n", "import \"time\"\n\n// Towel is the most useful thing.\nvar Towel = 42\n", 1))

	c := h.computeFor(zaphod)
	if len(c.notes) != 1 || c.notes[0].at != 12 || c.notes[0].last != 13 {
		t.Fatalf("placed: %+v", c.notes)
	}
	if n := onlyNote(t, zaphod); n.Start != 12 {
		t.Fatalf("the moved note keeps its old start: %+v", n)
	}
}

func TestANoteDisappearsWhenTheCodeUnderItChangesAgain(t *testing.T) {
	h, zaphod, dir := driveSession(t, "Zaphod")
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 10.0, "note", minutesWhy))
	writeDrive(t, dir, strings.Replace(driveBefore, "time.Second", "time.Hour", 1))

	if c := h.computeFor(zaphod); len(c.notes) != 0 || len(c.files) != 1 {
		t.Fatalf("a note on changed code still shows: %+v", c.notes)
	}
	if notes := zaphod.Snapshot().Meta.Notes; len(notes) != 0 {
		t.Fatalf("the stale note was kept: %+v", notes)
	}
	for deadline := time.Now().Add(2 * time.Second); strings.Contains(read(t, h.path), "every caller passes minutes"); time.Sleep(10 * time.Millisecond) {
		if time.Now().After(deadline) {
			t.Fatal("the stale note is still saved")
		}
	}
}

func TestNotesDisappearWhenTheirLinesLeaveTheDiff(t *testing.T) {
	h, zaphod, dir := driveSession(t, "Zaphod")
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 10.0, "note", minutesWhy))
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "side", "old", "start", 10.0, "note", "Seconds were 60 times too short."))
	if c := h.computeFor(zaphod); len(c.notes) != 2 {
		t.Fatalf("before the revert: %+v", c.notes)
	}
	writeDrive(t, dir, driveBefore)
	if c := h.computeFor(zaphod); len(c.notes) != 0 || len(zaphod.Snapshot().Meta.Notes) != 0 {
		t.Fatalf("notes on reverted lines: %+v", c.notes)
	}
}

func TestNotesGoWhenTheSessionsCheckpointIsGone(t *testing.T) {
	h, zaphod, _ := driveSession(t, "Zaphod")
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 10.0, "note", minutesWhy))
	zaphod.mu.Lock()
	zaphod.Meta.Checkpoints = []string{"4242424242424242424242424242424242424242"}
	zaphod.mu.Unlock()
	if c := h.computeFor(zaphod); len(c.notes) != 0 || len(zaphod.Snapshot().Meta.Notes) != 0 {
		t.Fatalf("a note outlived its checkpoint: %+v", c.notes)
	}
}

func TestADiffThatCannotBeReadKeepsTheNotes(t *testing.T) {
	_, zaphod, _ := driveSession(t, "Zaphod")
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 10.0, "note", minutesWhy))
	notes := zaphod.Snapshot().Meta.Notes
	for _, c := range []changes{{err: "git diff took longer than a minute"}, {noGit: true}} {
		if got := zaphod.hub.settleNotes(zaphod, notes, c); len(got.notes) != 0 {
			t.Fatalf("placed notes on a failed diff: %+v", got.notes)
		}
		onlyNote(t, zaphod)
	}
}

func TestANoteWrittenWhileTheDiffWasBeingReadIsKept(t *testing.T) {
	h, zaphod, dir := driveSession(t, "Zaphod")
	cps := zaphod.Snapshot().Meta.Checkpoints
	writeDrive(t, dir, driveBefore)
	stale := computeChanges("", dir, cps, changeLimits)
	writeDrive(t, dir, driveAfter)
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 10.0, "note", minutesWhy))

	h.settleNotes(zaphod, nil, stale)
	onlyNote(t, zaphod)
	before := zaphod.Snapshot().Meta.Notes
	mustAnnotate(t, zaphod, noteArgs("action", "replace", "id", before[0].ID, "note", "Deep Thought says minutes."))
	h.settleNotes(zaphod, before, stale)
	if n := onlyNote(t, zaphod); n.Text != "Deep Thought says minutes." {
		t.Fatalf("a note replaced during the read was dropped or reverted: %+v", n)
	}
}

func TestADeletedNoteLeavesTheCachedChangesAtOnce(t *testing.T) {
	h, zaphod, _ := driveSession(t, "Zaphod")
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 10.0, "note", minutesWhy))
	c := h.computeFor(zaphod)
	changeMu.Lock()
	changeStore[zaphod] = &changeState{c: c, have: true, base: c.base}
	changeMu.Unlock()
	t.Cleanup(func() { h.forgetChanges(zaphod) })
	if got, _ := h.changesOf(zaphod); len(got.notes) != 1 {
		t.Fatalf("cached notes: %+v", got.notes)
	}
	zaphod.mu.Lock()
	zaphod.Meta.Notes = nil
	zaphod.mu.Unlock()
	if got, _ := h.changesOf(zaphod); len(got.notes) != 0 {
		t.Fatalf("a deleted note still shows: %+v", got.notes)
	}
}

func annotatedDrive(t *testing.T, args ...map[string]any) (*Hub, *Agent, string, changes) {
	t.Helper()
	h, zaphod, dir := driveSession(t, "Zaphod")
	for _, a := range args {
		mustAnnotate(t, zaphod, a)
	}
	return h, zaphod, dir, h.computeFor(zaphod)
}

func noteRows(d *diffView) []string {
	var out []string
	for _, l := range d.lines {
		if l.kind == 'n' {
			out = append(out, l.text)
		}
	}
	return out
}

func openChanges(t *testing.T, a *Agent) (*View, *changesPane) {
	t.Helper()
	v := openView(a, &Agent{})
	v.hub, v.s = a.hub, &caution.Session{}
	c := a.hub.computeFor(a)
	changeMu.Lock()
	changeStore[a] = &changeState{c: c, have: true, base: c.base}
	changeMu.Unlock()
	t.Cleanup(func() { a.hub.forgetChanges(a) })
	p := newChangesPane(v.focus)
	v.focus.chg = p
	p.build()
	v.focus.node.Add(p.node)
	p.c, p.have = a.hub.changesOf(a)
	p.dv.measure = func() (float64, float64) { return 1200, 600 }
	p.render()
	return v, p
}

func TestDismissingANoteRemovesItForGood(t *testing.T) {
	h, zaphod, _, _ := annotatedDrive(t, noteArgs("path", drivePath, "start", 10.0, "note", minutesWhy))
	_, p := openChanges(t, zaphod)
	row := slices.IndexFunc(p.dv.lines, func(l diffLine) bool { return l.kind == 'n' })
	if row < 0 {
		t.Fatal("the note is not shown")
	}
	dismiss := p.dv.cards[0].hits[0]
	p.dv.press(p.dv.cardLeft()+dismiss.x0+8, float64(row)*diffRowH+noteCardGap+8)
	if notes := zaphod.Snapshot().Meta.Notes; len(notes) != 0 {
		t.Fatalf("after dismiss: %+v", notes)
	}
	if len(noteRows(p.dv)) != 0 {
		t.Fatal("the dismissed note still shows")
	}
	again := newHub(map[string]string{}, h.path).agentByID(zaphod.Meta.ID)
	if len(again.Meta.Notes) != 0 || len(again.Meta.Dismissed) != 1 {
		t.Fatalf("saved after dismiss: notes %+v dismissed %+v", again.Meta.Notes, again.Meta.Dismissed)
	}
	if c := h.computeFor(zaphod); len(c.notes) != 0 {
		t.Fatal("the dismissed note came back")
	}
}

func TestHidingNotesHidesThemInBothViewsAndIsSaved(t *testing.T) {
	h, zaphod, dir, _ := annotatedDrive(t, noteArgs("path", drivePath, "start", 10.0, "note", minutesWhy))
	v, p := openChanges(t, zaphod)
	edit := Entry{Kind: EntryTool, Tool: "Edit", Rev: 1, Diff: claudeEditDiff("Edit", demoDriveEdit(filepath.Join(dir, drivePath)))}
	inline := func() []noteSpot {
		sh := &shown{body: caution.VStack()}
		return v.focus.showDiff(sh, edit).spots
	}
	if len(p.dv.spots) != 1 || len(inline()) != 1 {
		t.Fatalf("before hiding: changes %d inline %d", len(p.dv.spots), len(inline()))
	}
	p.toggleNotes()
	if len(p.dv.spots) != 0 || len(noteRows(p.dv)) != 0 || len(inline()) != 0 {
		t.Fatalf("after hiding: changes %d inline %d", len(p.dv.spots), len(inline()))
	}
	if !strings.Contains(read(t, h.path), `"notesHidden": true`) || len(zaphod.Snapshot().Meta.Notes) != 1 {
		t.Fatal("hiding was not saved, or it deleted the note")
	}
	p.toggleNotes()
	if len(p.dv.spots) != 1 {
		t.Fatal("showing again did not bring the note back")
	}
}

func TestInlineDiffsShowNotesWhoseLinesStillMatch(t *testing.T) {
	_, zaphod, dir, c := annotatedDrive(t, noteArgs("path", drivePath, "start", 10.0, "note", minutesWhy))
	drive := claudeEditDiff("Edit", demoDriveEdit(filepath.Join(dir, drivePath)))
	lines, spots, _ := inlineSpots(drive, c.notes)
	if len(spots) != 1 || lines[spots[0].after].text != "\treturn time.Duration(cfg.JumpMinutes) * time.Minute" || lines[spots[0].after].kind != '+' {
		t.Fatalf("spots %+v in %+v", spots, lines)
	}
	patch := claudePatchDiff(map[string]any{"filePath": filepath.Join(dir, drivePath), "structuredPatch": []any{map[string]any{
		"oldStart": 9.0, "oldLines": 4.0, "newStart": 9.0, "newLines": 4.0,
		"lines": []any{" func Jump(cfg Config) time.Duration {", "-  return time.Duration(cfg.JumpMinutes) * time.Second", "+  return time.Duration(cfg.JumpMinutes) * time.Minute", " }"}}}})
	if _, spots, _ := inlineSpots(patch, c.notes); len(spots) != 1 {
		t.Fatalf("claude's patch shows tabs as two spaces and the note is lost: %+v", spots)
	}
	fish := []fileDiff{editFile(filepath.Join(dir, "src/babel/fish.go"), []diffLine{{kind: '+', text: "\treturn time.Duration(cfg.JumpMinutes) * time.Minute"}})}
	if _, spots, _ := inlineSpots(fish, c.notes); len(spots) != 0 {
		t.Fatalf("a note showed on another file's edit: %+v", spots)
	}
	old := []fileDiff{editFile(filepath.Join(dir, drivePath), []diffLine{{kind: ' ', text: "\treturn time.Duration(cfg.JumpMinutes) * time.Minute"}})}
	if _, spots, _ := inlineSpots(old, c.notes); len(spots) != 0 {
		t.Fatalf("a note showed on an edit that only has its line as context: %+v", spots)
	}
	writeDrive(t, dir, strings.Replace(driveBefore, "time.Second", "time.Hour", 1))
	if _, spots, _ := inlineSpots(drive, zaphod.hub.computeFor(zaphod).notes); len(spots) != 0 {
		t.Fatalf("an inline note survived its code changing: %+v", spots)
	}
}

func talkSetup(t *testing.T) (*Hub, *Agent, string, changes) {
	t.Helper()
	h, zaphod, dir, c := annotatedDrive(t, noteArgs("path", drivePath, "start", 10.0, "note", minutesWhy))
	h.bins = map[string]string{"codex": "/usr/bin/false", "claude": "/usr/bin/false", "gemini": "/usr/bin/false"}
	zaphod.Meta.Provider, zaphod.Meta.Goal = "codex", "Find the Question"
	zaphod.Entries = []Entry{
		{Kind: EntryUser, Text: "Tea first, then towels."},
		{Kind: EntryUser, Text: "The drive cuts out after 42 seconds. Fix the timeout."},
		{Kind: EntryTool, Tool: "Edit", Rev: 1, Diff: claudePatchDiff(map[string]any{"filePath": filepath.Join(dir, drivePath), "structuredPatch": []any{map[string]any{
			"oldStart": 9.0, "oldLines": 3.0, "newStart": 9.0, "newLines": 3.0,
			"lines": []any{" func Jump(cfg Config) time.Duration {", "-\treturn time.Duration(cfg.JumpMinutes) * time.Second", "+\treturn time.Duration(cfg.JumpMinutes) * time.Minute", " }"}}}})},
		{Kind: EntryUser, Text: "Now update the Guide entry."},
	}
	return h, zaphod, dir, c
}

func firstPrompt(t *testing.T, a *Agent) string {
	t.Helper()
	for _, e := range a.Snapshot().Entries {
		if e.Kind == EntryUser {
			return e.Text
		}
	}
	t.Fatal("the session got no first message")
	return ""
}

func TestCritiqueStartsAReadOnlySessionInTheOriginalsGoalAboutTheHunk(t *testing.T) {
	h, zaphod, dir, c := talkSetup(t)
	talk, err := h.StartTalk(zaphod, "Critique", "Is minutes right for the Vogon fleet too?", drivePath, c.files[0].lines)
	if err != nil {
		t.Fatal(err)
	}
	m := talk.Snapshot().Meta
	if m.Mode != "plan" || m.Provider != "codex" || m.Cwd != dir || m.Goal != "Find the Question" || m.Worktree != "" {
		t.Fatalf("meta: %+v", m)
	}
	if m.Title != "Critique · improbability.go" {
		t.Errorf("title %q", m.Title)
	}
	if a := m.About; a == nil || a.Session != zaphod.Meta.ID || a.Role != "Critique" || a.Path != drivePath || a.New != [2]int{10, 10} || a.Old != [2]int{10, 10} {
		t.Fatalf("about: %+v", m.About)
	}
	if !onWall(h, talk) {
		t.Fatal("the conversation is not a tile on the wall")
	}
	p := firstPrompt(t, talk)
	for _, want := range []string{
		"Review this change critically",
		"Is minutes right for the Vogon fleet too?",
		drivePath,
		"-\treturn time.Duration(cfg.JumpMinutes) * time.Second",
		"+\treturn time.Duration(cfg.JumpMinutes) * time.Minute",
		minutesWhy,
		"The drive cuts out after 42 seconds. Fix the timeout.",
		"Do not edit",
	} {
		if !strings.Contains(p, want) {
			t.Errorf("the first prompt lacks %q:\n%s", want, p)
		}
	}
	for _, not := range []string{"Tea first", "Guide entry"} {
		if strings.Contains(p, not) {
			t.Errorf("the first prompt quotes an unrelated message %q", not)
		}
	}
}

func TestExplainAndAskUseTheirOwnInstructionsAndAskNeedsAQuestion(t *testing.T) {
	h, zaphod, _, c := talkSetup(t)
	if _, err := h.StartTalk(zaphod, "Ask", "  ", drivePath, c.files[0].lines); err == nil {
		t.Fatal("Ask started with no question")
	}
	if _, err := h.StartTalk(zaphod, "Recite poetry", "", drivePath, c.files[0].lines); err == nil {
		t.Fatal("an unknown role started")
	}
	explain, err := h.StartTalk(zaphod, "Explain", "", drivePath, c.files[0].lines[4:6])
	if err != nil {
		t.Fatal(err)
	}
	if p := firstPrompt(t, explain); !strings.Contains(p, "Explain this change") || strings.Contains(p, "Review this change critically") {
		t.Fatalf("explain prompt:\n%s", p)
	}
	if a := explain.Snapshot().Meta.About; a.New != [2]int{10, 10} || a.Old != [2]int{10, 10} {
		t.Fatalf("a selection of two lines is about %v / %v", a.New, a.Old)
	}
	ask, err := h.StartTalk(zaphod, "Ask", "Why not hours?", drivePath, c.files[0].lines)
	if err != nil {
		t.Fatal(err)
	}
	if p := firstPrompt(t, ask); !strings.Contains(p, "Answer the user's question") || !strings.Contains(p, "Why not hours?") {
		t.Fatalf("ask prompt:\n%s", p)
	}
}

func TestAConversationAboutAChangeCannotEditFiles(t *testing.T) {
	h, zaphod, _, c := talkSetup(t)
	talk, err := h.StartTalk(zaphod, "Critique", "", drivePath, c.files[0].lines)
	if err != nil {
		t.Fatal(err)
	}
	talk.SetMode("acceptEdits")
	if m := talk.Snapshot().Meta.Mode; m != "plan" {
		t.Fatalf("the conversation switched to %s", m)
	}
	m := talk.Snapshot().Meta
	if params := codexStartParams(m, ""); params["approvalPolicy"] != "never" || params["sandbox"] != "read-only" {
		t.Fatalf("codex params: %+v", params)
	}
	if approval, sandbox := codexPolicyFor(m); approval != "never" || sandbox["type"] != "readOnly" {
		t.Fatalf("codex turn policy: %s %+v", approval, sandbox)
	}
	m.Provider = ""
	args := strings.Join(claudeArgs(m, nil), " ")
	if !strings.Contains(args, "--permission-mode plan") || !strings.Contains(args, "--disallowedTools Bash,Edit,MultiEdit,Write,NotebookEdit,ExitPlanMode") {
		t.Fatalf("claude args: %s", args)
	}
	zaphod.SetMode("acceptEdits")
	if zaphod.Snapshot().Meta.Mode != "acceptEdits" {
		t.Fatal("an ordinary session can no longer change mode")
	}
}

func TestSendToOriginalPassesTheConclusionToTheOriginalSession(t *testing.T) {
	h, zaphod, _, c := talkSetup(t)
	talk, err := h.StartTalk(zaphod, "Critique", "", drivePath, c.files[0].lines)
	if err != nil {
		t.Fatal(err)
	}
	if err := h.SendToOriginal(talk); err == nil {
		t.Fatal("sent with no reply yet")
	}
	talk.mu.Lock()
	talk.Entries = append(talk.Entries, Entry{Kind: EntryAssistant, Text: "Looks wrong."},
		Entry{Kind: EntryAssistant, Text: "Minutes is right, but Jump should reject negative values."})
	talk.mu.Unlock()
	if err := h.SendToOriginal(talk); err != nil {
		t.Fatal(err)
	}
	es := zaphod.Snapshot().Entries
	var last Entry
	for i := len(es) - 1; i >= 0; i-- {
		if es[i].Kind == EntryUser {
			last = es[i]
			break
		}
	}
	if last.Kind != EntryUser || !strings.Contains(last.Text, "Minutes is right, but Jump should reject negative values.") ||
		!strings.Contains(last.Text, "Critique") || !strings.Contains(last.Text, drivePath) || strings.Contains(last.Text, "Looks wrong.") {
		t.Fatalf("zaphod got %+v", last)
	}
	h.Remove(zaphod, false)
	if err := h.SendToOriginal(talk); err == nil || !strings.Contains(err.Error(), "gone") {
		t.Fatalf("sending to a removed session: %v", err)
	}
}

func TestAHunkShowsItsConversationsAndOffersDiscuss(t *testing.T) {
	h, zaphod, _, c := talkSetup(t)
	_, p := openChanges(t, zaphod)
	head := slices.IndexFunc(p.dv.lines, func(l diffLine) bool { return l.kind == '@' })
	labels := func() []string {
		var out []string
		for _, a := range p.dv.rowActions(head) {
			out = append(out, a.label)
		}
		return out
	}
	if got := labels(); !slices.Equal(got, []string{"Discuss"}) {
		t.Fatalf("hunk actions before: %q", got)
	}
	talk, err := h.StartTalk(zaphod, "Critique", "", drivePath, c.files[0].lines[3:5])
	if err != nil {
		t.Fatal(err)
	}
	if got := talksOn(h, zaphod, drivePath, c.files[0].lines, 0, len(c.files[0].lines)-1); len(got) != 1 || got[0] != talk {
		t.Fatalf("talks on the hunk: %v", got)
	}
	if got := talksOn(h, zaphod, "src/babel/fish.go", c.files[0].lines, 0, len(c.files[0].lines)-1); len(got) != 0 {
		t.Fatalf("talks on another file: %v", got)
	}
	p.render()
	if got := labels(); !slices.Equal(got, []string{"Discuss", "Open Critique"}) {
		t.Fatalf("hunk actions after: %q", got)
	}
}

func TestConversationsMatchClaudesPatchWhereTabsBecomeSpaces(t *testing.T) {
	h, zaphod, dir, c := talkSetup(t)
	zaphod.Entries[2].Diff = claudePatchDiff(map[string]any{"filePath": filepath.Join(dir, drivePath), "structuredPatch": []any{map[string]any{
		"oldStart": 10.0, "oldLines": 1.0, "newStart": 10.0, "newLines": 1.0,
		"lines": []any{"-  return time.Duration(cfg.JumpMinutes) * time.Second", "+  return time.Duration(cfg.JumpMinutes) * time.Minute"}}}})
	talk, err := h.StartTalk(zaphod, "Critique", "", drivePath, c.files[0].lines)
	if err != nil {
		t.Fatal(err)
	}
	if p := firstPrompt(t, talk); !strings.Contains(p, "Fix the timeout.") {
		t.Fatalf("the request behind the change is missing:\n%s", p)
	}
	if got := talksOnEdit(h, zaphod, zaphod.Entries, 2, zaphod.Entries[2].Diff[0]); len(got) != 1 {
		t.Fatalf("the inline diff does not see the conversation: %v", got)
	}
	inline, err := h.StartTalk(zaphod, "Explain", "", drivePath, zaphod.Entries[2].Diff[0].lines)
	if err != nil {
		t.Fatal(err)
	}
	if p := firstPrompt(t, inline); !strings.Contains(p, minutesWhy) {
		t.Fatalf("a conversation started from claude's patch lost the note:\n%s", p)
	}
}
