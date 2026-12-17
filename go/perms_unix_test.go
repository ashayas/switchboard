//go:build !windows

package main

import (
	"os"
	"path/filepath"
	"testing"
)

func mode(t *testing.T, p string) os.FileMode {
	t.Helper()
	st, err := os.Stat(p)
	if err != nil {
		t.Fatal(err)
	}
	return st.Mode().Perm()
}

func TestStateIsPrivateAndAnOldWorldReadableStateIsFixedOnStart(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "switchboard")
	if err := os.Mkdir(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(dir, "state.json")
	if err := os.WriteFile(path, []byte(`{"settings":{"lastCwd":"/heart-of-gold"}}`), 0o644); err != nil {
		t.Fatal(err)
	}
	h := newHub(nil, path)
	if m := mode(t, dir); m != 0o700 {
		t.Fatalf("state dir is %o after start, want 700", m)
	}
	if m := mode(t, path); m != 0o600 {
		t.Fatalf("state.json is %o after start, want 600", m)
	}
	h.save()
	if m := mode(t, path); m != 0o600 {
		t.Fatalf("state.json is %o after save, want 600", m)
	}
}

func TestANewStateDirIsPrivate(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "magrathea")
	path := filepath.Join(dir, "state.json")
	newHub(nil, path).save()
	if m := mode(t, dir); m != 0o700 {
		t.Fatalf("state dir is %o, want 700", m)
	}
	if m := mode(t, path); m != 0o600 {
		t.Fatalf("state.json is %o, want 600", m)
	}
}
