package main

import (
	"reflect"
	"testing"
	"unsafe"

	caution "github.com/nullentropy/caution"
)

func pressKey(t *testing.T, s *caution.Session, combo string) {
	t.Helper()
	field := func(name string) reflect.Value {
		f := reflect.ValueOf(s).Elem().FieldByName(name)
		return reflect.NewAt(f.Type(), unsafe.Pointer(f.UnsafeAddr())).Elem()
	}
	keys := field("keys").Interface().([]any)
	handlers := field("keyHandlers").Interface().(map[int]func())
	for _, key := range keys {
		if k := key.(map[string]any); k["key"] == combo {
			defer func() {
				if r := recover(); r != nil {
					t.Fatalf("%s left the view it was pressed in: %v", combo, r)
				}
			}()
			handlers[k["id"].(int)]()
			return
		}
	}
	t.Fatalf("no handler for %q", combo)
}

func TestArrowsAndJKMoveBetweenFilesWhileChangesIsOpen(t *testing.T) {
	h, zaphod, dir := driveSession(t, "Zaphod")
	writeRepoFile(t, dir, "babel.txt", "fish\n")
	writeRepoFile(t, dir, "towel.txt", "one\ntwo\n")
	ford := wallSession(t, h, Meta{Title: "Ford", Cwd: t.TempDir()})
	mustAnnotate(t, zaphod, noteArgs("path", drivePath, "start", 10.0, "note", minutesWhy))
	v, p := openChanges(t, zaphod)
	v.tiles = map[*Agent]*tile{}
	v.buildWall()
	v.addTile(zaphod)
	v.addTile(ford)
	v.bindKeys()
	if len(p.c.files) != 3 {
		t.Fatalf("want 3 changed files, have %d", len(p.c.files))
	}
	files := []string{p.c.files[0].path, p.c.files[1].path, p.c.files[2].path}
	for _, step := range []struct {
		key  string
		want string
	}{{"down", files[1]}, {"j", files[2]}, {"down", files[2]}, {"up", files[1]}, {"k", files[0]}, {"k", files[0]}} {
		pressKey(t, v.s, step.key)
		if v.focus == nil || v.focus.a != zaphod || !p.isOpen() {
			t.Fatalf("%s left the Changes view of the open session", step.key)
		}
		if p.sel != step.want {
			t.Fatalf("%s selected %q, want %q", step.key, p.sel, step.want)
		}
		if p.rows[step.want].Prop("bg") != "$control" {
			t.Fatalf("%s did not highlight %q", step.key, step.want)
		}
	}
	pressKey(t, v.s, "n")
	if p.sel != drivePath || p.dv.focus == "" {
		t.Fatalf("n did not jump to the note: selected %q, focus %q", p.sel, p.dv.focus)
	}
	pressKey(t, v.s, "escape")
	if p.isOpen() || v.focus == nil || v.focus.a != zaphod {
		t.Fatal("Esc did not close Changes back to the conversation")
	}
}
