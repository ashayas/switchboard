package platform

import (
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"
)

func init() {
	lockPath := os.Getenv("SWITCHBOARD_TEST_NEW_COPY_LOCK")
	switch os.Getenv("SWITCHBOARD_TEST_NEW_COPY") {
	case "starts":
		if _, err := LockFile(lockPath, 0); err != nil {
			os.Exit(1)
		}
		ReportStarted()
		time.Sleep(time.Minute)
		os.Exit(0)
	case "quits":
		os.Exit(42)
	case "locks-then-quits":
		LockFile(lockPath, 0)
		time.Sleep(200 * time.Millisecond)
		os.Exit(43)
	}
}

func relaunchInto(t *testing.T, behavior string) (exitCode int, err error) {
	path := filepath.Join(t.TempDir(), "heart-of-gold.lock")
	lock, err := LockFile(path, 0)
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("SWITCHBOARD_TEST_NEW_COPY", behavior)
	t.Setenv("SWITCHBOARD_TEST_NEW_COPY_LOCK", path)
	exitCode = -1
	old := exitProcess
	exitProcess = func(c int) { exitCode = c }
	defer func() { exitProcess = old }()
	err = Relaunch(os.Args[0], nil, lock)
	b, _ := os.ReadFile(path)
	if pid, _ := strconv.Atoi(strings.TrimSpace(string(b))); pid != os.Getpid() {
		if p, err := os.FindProcess(pid); err == nil {
			t.Cleanup(func() { p.Kill() })
		}
	}
	return exitCode, err
}

func TestRelaunchHandover(t *testing.T) {
	code, err := relaunchInto(t, "starts")
	if err != nil || code != 0 {
		t.Fatalf("Relaunch = %v with exit code %d, want exit 0 once the new copy started", err, code)
	}
}

func TestRelaunchQuit(t *testing.T) {
	for behavior, status := range map[string]string{"quits": "42", "locks-then-quits": "43"} {
		start := time.Now()
		code, err := relaunchInto(t, behavior)
		if err == nil || !strings.Contains(err.Error(), status) {
			t.Fatalf("%s: Relaunch = %v, want the new copy's exit status %s", behavior, err, status)
		}
		if code != -1 {
			t.Fatalf("%s: this process exited with %d although the new copy never started", behavior, code)
		}
		if time.Since(start) > 10*time.Second {
			t.Fatalf("%s: Relaunch waited out its timeout instead of seeing the new copy quit", behavior)
		}
	}
}
