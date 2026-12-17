package main

import (
	"os"
	"path/filepath"
	"testing"
	"time"
)

func waitCounts(t *testing.T, h *Hub, a *Agent, added, deleted int) {
	t.Helper()
	deadline := time.Now().Add(5 * time.Second)
	for time.Now().Before(deadline) {
		if c, ok := h.changesOf(a); ok && c.added == added && c.deleted == deleted {
			return
		}
		time.Sleep(20 * time.Millisecond)
	}
	c, ok := h.changesOf(a)
	t.Fatalf("counts never became +%d −%d: ok %v, +%d −%d", added, deleted, ok, c.added, c.deleted)
}

func TestCountsUpdateWhileTheTurnIsStillEditing(t *testing.T) {
	h, zaphod, dir := driveSession(t, "Zaphod")
	t.Cleanup(func() { h.forgetChanges(zaphod) })
	zaphod.mu.Lock()
	zaphod.State = Working
	zaphod.toolIdx = map[string]int{"towel": 0}
	zaphod.Entries = []Entry{{Kind: EntryTool, Tool: "Edit"}}
	zaphod.setDiff("towel", claudeEditDiff("Edit", demoDriveEdit(filepath.Join(dir, drivePath))))
	zaphod.mu.Unlock()
	waitCounts(t, h, zaphod, 1, 1)

	writeDrive(t, dir, driveAfter+"\nvar Towel = 42\n")
	zaphod.mu.Lock()
	zaphod.setDiff("towel", claudeEditDiff("Edit", demoDriveEdit(filepath.Join(dir, drivePath))))
	zaphod.mu.Unlock()
	waitCounts(t, h, zaphod, 3, 1)
}

func TestTheFirstCheckpointRecomputesTheCounts(t *testing.T) {
	h, zaphod, dir := driveSession(t, "Zaphod")
	t.Cleanup(func() { h.forgetChanges(zaphod) })
	h.bins = map[string]string{"claude": "/usr/bin/false"}
	zaphod.mu.Lock()
	zaphod.Meta.Checkpoints = nil
	zaphod.mu.Unlock()
	writeDrive(t, dir, driveBefore)
	c := h.computeFor(zaphod)
	changeMu.Lock()
	changeStore[zaphod] = &changeState{c: c, have: true, base: c.base}
	changeMu.Unlock()
	zaphod.Send("Don't Panic.")
	if base := zaphod.Snapshot().Meta.Checkpoints; len(base) != 1 || base[0] == "" {
		t.Fatalf("no checkpoint: %v", base)
	}
	waitCounts(t, h, zaphod, 0, 0)
}

func primeCounts(t *testing.T, h *Hub, a *Agent) {
	t.Helper()
	t.Cleanup(func() { h.forgetChanges(a) })
	c := h.computeFor(a)
	changeMu.Lock()
	changeStore[a] = &changeState{c: c, have: true, base: c.base}
	changeMu.Unlock()
	a.mu.Lock()
	a.State = Working
	a.mu.Unlock()
}

func writeRepoFile(t *testing.T, dir, name, body string) {
	t.Helper()
	if err := os.WriteFile(filepath.Join(dir, name), []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
}

func TestABashCommandThatWritesFilesUpdatesTheCountsBeforeTheTurnEnds(t *testing.T) {
	h, zaphod, dir := driveSession(t, "Zaphod")
	primeCounts(t, h, zaphod)
	claudeSays(zaphod, toolUse("towel", "Bash", map[string]any{"command": "cat > towel.txt <<EOF"}))
	writeRepoFile(t, dir, "towel.txt", "one\ntwo\nthree\n")
	claudeSays(zaphod, toolResultFor("towel", ""))
	waitCounts(t, h, zaphod, 4, 1)
}

func TestASubagentEditUpdatesTheCountsBeforeItsTaskEnds(t *testing.T) {
	h, zaphod, dir := driveSession(t, "Zaphod")
	primeCounts(t, h, zaphod)
	claudeSays(zaphod, toolUse("babel", "Agent", map[string]any{"description": "fish"}))
	writeRepoFile(t, dir, "fish.txt", "babel\n")
	result := toolResultFor("sub", "")
	result["parent_tool_use_id"] = "babel"
	claudeSays(zaphod, result)
	waitCounts(t, h, zaphod, 2, 1)
}
