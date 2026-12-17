package platform

import (
	"bufio"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"
)

func init() {
	if path := os.Getenv("SWITCHBOARD_TEST_HOLD_LOCK"); path != "" {
		f, err := LockFile(path, 0)
		if err != nil {
			os.Exit(1)
		}
		os.Stdout.WriteString("locked\n")
		time.Sleep(time.Minute)
		f.Close()
		os.Exit(0)
	}
}

func TestLockFileIsFreedWhenTheHolderIsKilled(t *testing.T) {
	path := filepath.Join(t.TempDir(), "lock")
	holder := exec.Command(os.Args[0])
	holder.Env = append(os.Environ(), "SWITCHBOARD_TEST_HOLD_LOCK="+path)
	out, err := holder.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	if err := holder.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { holder.Process.Kill(); holder.Wait() })
	if line, _ := bufio.NewReader(out).ReadString('\n'); line != "locked\n" {
		t.Fatalf("holder said %q", line)
	}
	if _, err := LockFile(path, 0); !errors.Is(err, ErrLocked) {
		t.Fatalf("LockFile while another process holds it = %v, want ErrLocked", err)
	}
	holder.Process.Kill()
	holder.Wait()
	f, err := LockFile(path, 0)
	if err != nil {
		t.Fatalf("LockFile after the holder was killed: %v", err)
	}
	f.Close()
}

func TestLockFileRefusesASecondHolderUntilTheFirstCloses(t *testing.T) {
	path := filepath.Join(t.TempDir(), "lock")
	first, err := LockFile(path, 0)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := LockFile(path, 0); !errors.Is(err, ErrLocked) {
		t.Fatalf("second LockFile = %v, want ErrLocked", err)
	}
	b, _ := os.ReadFile(path)
	if pid, _ := strconv.Atoi(strings.TrimSpace(string(b))); pid != os.Getpid() {
		t.Fatalf("lock file holds %q, want this pid %d", b, os.Getpid())
	}
	first.Close()
	second, err := LockFile(path, 0)
	if err != nil {
		t.Fatalf("LockFile after the holder closed: %v", err)
	}
	second.Close()
}

func TestLockFileWaitsForAHolderThatLetsGo(t *testing.T) {
	path := filepath.Join(t.TempDir(), "lock")
	first, err := LockFile(path, 0)
	if err != nil {
		t.Fatal(err)
	}
	time.AfterFunc(100*time.Millisecond, func() { first.Close() })
	second, err := LockFile(path, 2*time.Second)
	if err != nil {
		t.Fatalf("LockFile while the holder lets go: %v", err)
	}
	second.Close()
}
