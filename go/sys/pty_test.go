package sys

import (
	"io"
	"os"
	"runtime"
	"strings"
	"testing"
)

func TestACommandStartedInATerminalSeesOne(t *testing.T) {
	argv := []string{"sh", "-c", `test -t 0 && test -t 1 && echo terminal; read line; echo "got $line"`}
	if runtime.GOOS == "windows" {
		argv = []string{"powershell", "-NoProfile", "-Command", `if (-not [Console]::IsInputRedirected) { 'terminal' }; $l = Read-Host; "got $l"`}
	}
	term, err := StartTerminal(argv, "", os.Environ())
	if err != nil {
		t.Fatal(err)
	}
	defer term.Close()
	if _, err := term.Write([]byte("hello\r")); err != nil {
		t.Fatal(err)
	}
	done := make(chan string)
	go func() {
		b, _ := io.ReadAll(term)
		done <- string(b)
	}()
	if err := term.Wait(); err != nil {
		t.Fatal(err)
	}
	out := strings.ReplaceAll(<-done, "\r", "")
	if !strings.Contains(out, "terminal\n") || !strings.Contains(out, "got hello") {
		t.Fatalf("output %q", out)
	}
}
