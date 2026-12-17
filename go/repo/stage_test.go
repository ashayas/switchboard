package repo

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"switchboard/host"
)

func lines(added string, removed ...string) *Lines {
	l := &Lines{Added: map[string]bool{}, Removed: map[string]bool{}}
	l.Added[added] = true
	for _, s := range removed {
		l.Removed[s] = true
	}
	return l
}

func TestAHunkGoesToTheSessionWhoseEditsWroteItsLines(t *testing.T) {
	me := lines("x := compute()")
	me.Added[""] = true
	other := map[string]*Lines{"Trillian": lines("y := other()")}
	cases := []struct {
		name string
		hunk []string
		want Verdict
	}{
		{"all mine", []string{"+x := compute()", "+"}, Mine},
		{"all theirs", []string{"+y := other()"}, NotMine},
		{"nobody's", []string{"+z := 3"}, NotMine},
		{"both", []string{"+x := compute()", "+y := other()"}, Unsure},
		{"mine next to an edit nobody recorded", []string{"+x := compute()", "+z := 3"}, Unsure},
		{"a blank line alone with mine", []string{"+"}, Mine},
	}
	for _, c := range cases {
		if got, _ := Attribute(Hunk{Head: "@@ -1 +1 @@", Lines: c.hunk}, me, other); got != c.want {
			t.Errorf("%s: got %d, want %d", c.name, got, c.want)
		}
	}
	both := map[string]*Lines{"Trillian": lines("x := compute()")}
	if got, _ := Attribute(Hunk{Lines: []string{"+x := compute()"}}, me, both); got != Unsure {
		t.Errorf("a line both sessions wrote: got %d, want Unsure", got)
	}
	over := map[string]*Lines{"Trillian": lines("x := 2", "x := compute()")}
	if got, who := Attribute(Hunk{Lines: []string{"-x := compute()", "+x := 2"}}, me, over); got != NotMine || who != "" {
		t.Errorf("another session rewrote my line: got %d %q, want NotMine", got, who)
	}
}

func TestStagingASessionLeavesAnotherSessionsHunkInTheSameFileUnstaged(t *testing.T) {
	dir := t.TempDir()
	sh := func(script string) string {
		t.Helper()
		out, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: dir, Argv: []string{"sh", "-c", script}})
		if err != nil {
			t.Fatal(script, err)
		}
		return string(out)
	}
	var base []string
	for i := range 30 {
		base = append(base, "line "+string(rune('a'+i%26))+string(rune('0'+i/26)))
	}
	if err := os.WriteFile(filepath.Join(dir, "f.txt"), []byte(strings.Join(base, "\n")+"\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	sh("git init -q -b main . && git config user.email t@t && git config user.name t && git add f.txt && git commit -qm init")
	edited := append([]string(nil), base...)
	edited[2] = "mine one"
	edited[25] = "theirs one"
	if err := os.WriteFile(filepath.Join(dir, "f.txt"), []byte(strings.Join(edited, "\n")+"\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "new.txt"), []byte("brand new\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	me := Claims{Name: "Arthur", Files: map[string]*Lines{
		filepath.Join(dir, "f.txt"):   lines("mine one", base[2]),
		filepath.Join(dir, "new.txt"): lines("brand new"),
	}}
	them := Claims{Name: "Trillian", Files: map[string]*Lines{filepath.Join(dir, "f.txt"): lines("theirs one", base[25])}}
	out, err := Direct{H: &host.Local{}}.StageSession(dir, me, []Claims{them})
	if err != nil {
		t.Fatal(err)
	}
	if out.Files != 2 || out.Hunks != 2 {
		t.Fatalf("staged %+v, want 2 files and 2 hunks", out)
	}
	staged := sh("git diff --cached -U0")
	if !strings.Contains(staged, "+mine one") || !strings.Contains(staged, "+brand new") || strings.Contains(staged, "theirs one") {
		t.Fatalf("staged:\n%s", staged)
	}
	if left := sh("git diff -U0"); !strings.Contains(left, "+theirs one") || strings.Contains(left, "mine one") {
		t.Fatalf("left unstaged:\n%s", left)
	}

	sh("git reset -q")
	edited[2] = "shared line"
	if err := os.WriteFile(filepath.Join(dir, "f.txt"), []byte(strings.Join(edited, "\n")+"\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	me.Files[filepath.Join(dir, "f.txt")].Added["shared line"] = true
	them.Files[filepath.Join(dir, "f.txt")].Removed["mine one"] = true
	them.Files[filepath.Join(dir, "f.txt")].Added["shared line"] = true
	them.Files[filepath.Join(dir, "f.txt")].Added["line c0 again"] = true
	edited[3] = "line c0 again"
	if err := os.WriteFile(filepath.Join(dir, "f.txt"), []byte(strings.Join(edited, "\n")+"\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	_, err = Direct{H: &host.Local{}}.StageSession(dir, me, []Claims{them})
	if _, ok := err.(StageError); !ok {
		t.Fatalf("two sessions on the same lines: err = %v, want a refusal", err)
	}
	if staged := sh("git diff --cached"); staged != "" {
		t.Fatalf("a refusal staged:\n%s", staged)
	}
}
