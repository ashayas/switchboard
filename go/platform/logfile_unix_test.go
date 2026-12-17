//go:build !windows

package platform

import (
	"os"
	"path/filepath"
	"testing"
)

func perm(t *testing.T, p string) os.FileMode {
	t.Helper()
	st, err := os.Stat(p)
	if err != nil {
		t.Fatal(err)
	}
	return st.Mode().Perm()
}

func TestTheLogIsPrivateAndAnOldWorldReadableLogIsFixed(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "switchboard")
	if err := os.Mkdir(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	p := filepath.Join(dir, "switchboard.log")
	if err := os.WriteFile(p, []byte("Don't panic\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	f := openLog(p, true)
	if f == nil {
		t.Fatal("openLog failed")
	}
	f.Close()
	if m := perm(t, p); m != 0o600 {
		t.Fatalf("log is %o, want 600", m)
	}
	if m := perm(t, dir); m != 0o700 {
		t.Fatalf("log dir is %o, want 700", m)
	}
}

func TestASharedLogDirKeepsItsMode(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "Logs")
	if err := os.Mkdir(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	p := filepath.Join(dir, "Switchboard.log")
	f := openLog(p, false)
	if f == nil {
		t.Fatal("openLog failed")
	}
	f.Close()
	if m := perm(t, p); m != 0o600 {
		t.Fatalf("log is %o, want 600", m)
	}
	if m := perm(t, dir); m != 0o755 {
		t.Fatalf("shared log dir changed to %o", m)
	}
}
