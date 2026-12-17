//go:build !windows

package platform

import (
	"os"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"
)

func TestAnAppOpenedFromFinderFindsAgentsOnTheLoginShellsPath(t *testing.T) {
	dir := t.TempDir()
	shell := dir + "/fakesh"
	os.WriteFile(shell, []byte("#!/bin/sh\necho 'Share and enjoy'\nPATH=/Users/arthur/.local/bin:/usr/bin\neval \"$2\"\n"), 0o755)
	if got := loginPath(shell); got != "/Users/arthur/.local/bin:/usr/bin" {
		t.Fatalf("got %q", got)
	}
	if got := loginPath(dir + "/missing"); got != "" {
		t.Fatalf("a broken shell gave %q", got)
	}
}

func TestLoginPathHang(t *testing.T) {
	dir := t.TempDir()
	shell := dir + "/marvin"
	pidFile := dir + "/towel"
	os.WriteFile(shell, []byte("#!/bin/sh\nsleep 100 &\necho $! > "+pidFile+"\nsleep 100\n"), 0o755)
	old := loginPathTimeout
	loginPathTimeout = 300 * time.Millisecond
	defer func() { loginPathTimeout = old }()
	done := make(chan string, 1)
	go func() { done <- loginPath(shell) }()
	var pid int
	t.Cleanup(func() {
		if pid > 0 {
			syscall.Kill(pid, syscall.SIGKILL)
		}
	})
	select {
	case got := <-done:
		if got != "" {
			t.Fatalf("a hung shell gave %q", got)
		}
	case <-time.After(3 * time.Second):
		b, _ := os.ReadFile(pidFile)
		pid, _ = strconv.Atoi(strings.TrimSpace(string(b)))
		t.Fatal("loginPath did not return after its timeout")
	}
	b, err := os.ReadFile(pidFile)
	if err != nil {
		t.Fatal(err)
	}
	pid, _ = strconv.Atoi(strings.TrimSpace(string(b)))
	for i := 0; i < 50; i++ {
		if syscall.Kill(pid, 0) != nil {
			pid = 0
			return
		}
		time.Sleep(20 * time.Millisecond)
	}
	t.Fatalf("the shell's child %d is still running", pid)
}
