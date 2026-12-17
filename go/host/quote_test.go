package host

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func TestAWordStartingWithEqualsIsQuotedForZsh(t *testing.T) {
	if got := Quote("=ls"); got != "'=ls'" {
		t.Fatalf("Quote(=ls) = %s", got)
	}
	if got := Quote("a=b"); got != "a=b" {
		t.Fatalf("Quote(a=b) = %s", got)
	}
}

func TestRealPathWorksWhereRealpathTakesNoDoubleDash(t *testing.T) {
	bin := t.TempDir()
	fake := "#!/bin/sh\nfor a; do [ \"$a\" = -- ] && { echo \"--: No such file or directory\" >&2; exit 1; }; done\nexec /bin/realpath \"$@\" 2>/dev/null || exec /usr/bin/realpath \"$@\"\n"
	if err := os.WriteFile(filepath.Join(bin, "realpath"), []byte(fake), 0o755); err != nil {
		t.Fatal(err)
	}
	dir := t.TempDir()
	file := filepath.Join(dir, "f.txt")
	if err := os.WriteFile(file, nil, 0o644); err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command("sh", "-c", realPathScript(file))
	cmd.Env = append(os.Environ(), "PATH="+bin+":/usr/bin:/bin")
	out, err := cmd.CombinedOutput()
	want, _ := filepath.EvalSymlinks(file)
	if err != nil || strings.TrimSpace(string(out)) != want {
		t.Fatalf("%q %v, want %s", out, err, want)
	}
}

func TestAWakeScriptRunsInThisMachinesShell(t *testing.T) {
	out, err := shellCmd(context.Background(), "echo wake").Output()
	if err != nil || strings.TrimSpace(string(out)) != "wake" {
		t.Fatalf("%q %v", out, err)
	}
}
