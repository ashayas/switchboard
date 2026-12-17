package main

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func twoFileNotes(t *testing.T) (*Hub, *Agent, string) {
	t.Helper()
	h, zaphod, dir := driveSession(t, "Zaphod")
	os.WriteFile(filepath.Join(dir, "magrathea", "a.txt"), []byte("fjords\n"), 0o644)
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 10.0, "note", minutesWhy))
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "side", "old", "start", 10.0, "note", "Seconds were 60 times too short."))
	mustAnnotate(t, zaphod, noteArgs("path", "magrathea/a.txt", "start", 1.0, "note", "Slartibartfast won an award for these."))
	return h, zaphod, dir
}

func TestNextNoteWalksEveryNoteAcrossFilesInOrder(t *testing.T) {
	_, zaphod, _ := twoFileNotes(t)
	v, p := openChanges(t, zaphod)
	var got []string
	for range 4 {
		v.nextNote(1)
		got = append(got, p.sel+" "+p.dv.focus)
	}
	notes := zaphod.Snapshot().Meta.Notes
	id := func(text string) string {
		return notes[slices.IndexFunc(notes, func(n Note) bool { return strings.HasPrefix(n.Text, text) })].ID
	}
	want := []string{
		"magrathea/a.txt " + id("Slartibartfast"),
		drivePath + " " + id("Seconds"),
		drivePath + " " + id("The config"),
		"magrathea/a.txt " + id("Slartibartfast"),
	}
	if !slices.Equal(got, want) {
		t.Fatalf("n order:\n%s\nwant\n%s", strings.Join(got, "\n"), strings.Join(want, "\n"))
	}
	v.nextNote(-1)
	if p.sel+" "+p.dv.focus != want[2] {
		t.Fatalf("N went to %s %s", p.sel, p.dv.focus)
	}
	lit := false
	for _, c := range p.dv.cards {
		if c.id == p.dv.focus && c.node.Parent() != nil && c.node.Prop("borderColor") == "$accent" {
			lit = true
		}
	}
	if !lit {
		t.Fatal("the focused note is not highlighted")
	}
}
