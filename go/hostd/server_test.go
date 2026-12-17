package hostd

import (
	"bufio"
	"bytes"
	"encoding/json"
	"io"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"switchboard/host"
)

func TestAConnectionThatCannotTakeAWriteIsClosed(t *testing.T) {
	old := writeTimeout
	writeTimeout = 100 * time.Millisecond
	t.Cleanup(func() { writeTimeout = old })
	a, b := net.Pipe()
	c := &sconn{w: bufio.NewWriter(a), c: a}
	if err := c.send(Msg{Ev: "line", Data: []byte("x")}); err == nil {
		t.Fatal("a write nobody read succeeded")
	}
	done := make(chan error, 1)
	go func() { _, err := io.ReadAll(b); done <- err }()
	select {
	case <-done:
	case <-time.After(2 * time.Second):
		t.Fatal("the connection was left open after a failed write")
	}
}

func TestInputWrittenAfterTheLogIsCutIsNotMissingOutput(t *testing.T) {
	dir := t.TempDir()
	_ = os.MkdirAll(filepath.Join(dir, "logs"), 0o700)
	s := NewServer(dir, "test")
	res, err := s.start(nil, host.Spec{Argv: []string{"sh", "-c", `echo one; cat > /dev/null`}})
	if err != nil {
		t.Fatal(err)
	}
	p := s.proc(res.Proc)
	deadline := time.Now().Add(5 * time.Second)
	for {
		p.mu.Lock()
		n := p.seq
		p.mu.Unlock()
		if n >= 1 || time.Now().After(deadline) {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	p.mu.Lock()
	p.cut = true
	p.mu.Unlock()
	if _, err := s.procIO(Msg{Op: "write", Proc: res.Proc, Data: []byte("hi\n")}); err != nil {
		t.Fatal(err)
	}
	a, _ := net.Pipe()
	info, err := s.attach(&sconn{w: bufio.NewWriter(io.Discard), c: a}, res.Proc, 1)
	if err != nil || info.Cut {
		t.Fatalf("attach after the last output: cut %v, %v", info.Cut, err)
	}
	s.forget(res.Proc)
}

func TestADaemonStartsWithNoLogsLeftFromBefore(t *testing.T) {
	dir := t.TempDir()
	_ = os.MkdirAll(filepath.Join(dir, "logs"), 0o700)
	stale := filepath.Join(dir, "logs", "old.log")
	_ = os.WriteFile(stale, []byte("x"), 0o600)
	s := NewServer(dir, "test")
	if err := s.clearLogs(); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(stale); err == nil {
		t.Fatal("a log from an earlier daemon is still there")
	}
}

func TestTwoDaemonsStartingTogetherLeaveOneRunning(t *testing.T) {
	for i := 0; i < 20; i++ {
		dir, err := os.MkdirTemp("/tmp", testDirPrefix)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { os.RemoveAll(dir) })
		errs := make(chan error, 2)
		start := make(chan struct{})
		for range 2 {
			go func() {
				<-start
				errs <- NewServer(dir, "b").Serve()
			}()
		}
		close(start)
		select {
		case <-errs:
		case <-time.After(5 * time.Second):
			t.Fatalf("try %d: both daemons are running", i)
		}
		select {
		case err := <-errs:
			t.Fatalf("try %d: no daemon is running: %v", i, err)
		case <-time.After(200 * time.Millisecond):
		}
		c, err := net.Dial("unix", SocketPath(dir))
		if err != nil {
			t.Fatalf("try %d: the running daemon is not on the socket: %v", i, err)
		}
		c.Close()
	}
}

func TestRepoCallsUseTheLoginPathTheClientSends(t *testing.T) {
	bin := t.TempDir()
	if err := os.WriteFile(filepath.Join(bin, "git"), []byte("#!/bin/sh\necho login-git\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	s := NewServer(t.TempDir(), "b")
	s.handle(&sconn{s: s, w: bufio.NewWriter(io.Discard)}, Msg{Op: "config", Args: []byte(`{"path":"` + bin + `:/usr/bin:/bin"}`)})
	res, err := s.repoCall("Git", []byte(`["`+bin+`",null,"version"]`))
	if out, _ := res.([]any); err != nil || len(out) == 0 || out[0] != "login-git" {
		t.Fatalf("git came from the daemon's own PATH: %v %v", res, err)
	}
}

func TestADaemonKeepsAnExitNoClientHasSeen(t *testing.T) {
	dir := t.TempDir()
	_ = os.MkdirAll(filepath.Join(dir, "logs"), 0o700)
	s := NewServer(dir, "test")
	res, err := s.start(nil, host.Spec{Argv: []string{"sh", "-c", `echo last words`}})
	if err != nil {
		t.Fatal(err)
	}
	p := s.proc(res.Proc)
	for deadline := time.Now().Add(5 * time.Second); ; time.Sleep(10 * time.Millisecond) {
		p.mu.Lock()
		done := p.exited
		p.mu.Unlock()
		if done || time.Now().After(deadline) {
			break
		}
	}
	s.mu.Lock()
	s.lastSeen = time.Now().Add(-time.Hour)
	s.mu.Unlock()
	if s.reapOnce() {
		t.Fatal("the daemon would exit and delete the log of an exit no client has seen")
	}
	s.forget(res.Proc)
	if !s.reapOnce() {
		t.Fatal("the daemon stays with nothing left")
	}
}

func TestAgentsGetTheLoginEnvironmentTheClientSends(t *testing.T) {
	dir := t.TempDir()
	_ = os.MkdirAll(filepath.Join(dir, "logs"), 0o700)
	s := NewServer(dir, "test")
	s.handle(&sconn{s: s, w: bufio.NewWriter(io.Discard)}, Msg{Op: "config", Args: []byte(`{"env":["FOO=from login","BAR=from login"]}`)})
	res, err := s.start(nil, host.Spec{Env: []string{"BAR=from account"}, Argv: []string{"sh", "-c", `printf '%s|%s' "$FOO" "$BAR"`}})
	if err != nil {
		t.Fatal(err)
	}
	p := s.proc(res.Proc)
	<-p.p.Done()
	log, _ := s.readLog(res.Proc)
	if len(log) == 0 || string(log[len(log)-1].Data) != "from login|from account" {
		t.Fatalf("log %+v", log)
	}
	s.forget(res.Proc)
}

func TestAnAgentThatStopsReadingDoesNotHoldTheConnection(t *testing.T) {
	dir := t.TempDir()
	_ = os.MkdirAll(filepath.Join(dir, "logs"), 0o700)
	s := NewServer(dir, "test")
	stuck, err := s.start(nil, host.Spec{Argv: []string{"sleep", "30"}})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { s.forget(stuck.Proc) })
	big := append(bytes.Repeat([]byte("x"), 1<<20), '\n')
	done := make(chan error, 1)
	go func() { _, err := s.procIO(Msg{Op: "write", Proc: stuck.Proc, Seq: 1, Data: big}); done <- err }()
	select {
	case <-done:
	case <-time.After(3 * time.Second):
		t.Fatal("a write to an agent that reads nothing held the connection's reader")
	}
}

func TestAReconnectAfterTheLogCapGetsTheLinesSinceTheCut(t *testing.T) {
	dir := t.TempDir()
	_ = os.MkdirAll(filepath.Join(dir, "logs"), 0o700)
	s := NewServer(dir, "test")
	res, err := s.start(nil, host.Spec{Argv: []string{"sh", "-c", `echo one; read x; echo two; echo three; cat > /dev/null`}})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { s.forget(res.Proc) })
	p := s.proc(res.Proc)
	waitSeq := func(n uint64) {
		t.Helper()
		for deadline := time.Now().Add(5 * time.Second); ; time.Sleep(10 * time.Millisecond) {
			p.mu.Lock()
			got := p.outSeq
			p.mu.Unlock()
			if got >= n {
				return
			}
			if time.Now().After(deadline) {
				t.Fatalf("output %d, want %d", got, n)
			}
		}
	}
	waitSeq(1)
	p.mu.Lock()
	p.cut = true
	p.mu.Unlock()
	if _, err := s.procIO(Msg{Op: "write", Proc: res.Proc, Seq: 1, Data: []byte("go\n")}); err != nil {
		t.Fatal(err)
	}
	waitSeq(4)
	a, b := net.Pipe()
	got := make(chan []string, 1)
	go func() {
		var lines []string
		sc := bufio.NewScanner(b)
		for sc.Scan() {
			var m Msg
			_ = json.Unmarshal(sc.Bytes(), &m)
			lines = append(lines, string(m.Data))
			if len(lines) == 2 {
				break
			}
		}
		got <- lines
	}()
	info, err := s.attach(&sconn{w: bufio.NewWriter(a), c: a}, res.Proc, 1)
	if err != nil || info.Cut {
		t.Fatalf("attach after the cap: cut %v, %v", info.Cut, err)
	}
	if lines := <-got; strings.Join(lines, ",") != "two,three" {
		t.Fatalf("replayed %q", lines)
	}
}

func TestLoggedInputLeavesOutLongValues(t *testing.T) {
	img := strings.Repeat("A", 200<<10)
	in := []byte(`{"type":"user","message":{"content":[{"type":"text","text":"look"},{"type":"image","source":{"type":"base64","data":"` + img + `"}}]}}`)
	out := SlimInput(in)
	if len(out) > 1<<10 || !bytes.Contains(out, []byte(`"look"`)) {
		t.Fatalf("logged input %d bytes: %.200s", len(out), out)
	}
}

func TestADaemonInALongFolderStillListens(t *testing.T) {
	base, err := os.MkdirTemp("/tmp", testDirPrefix)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { os.RemoveAll(base) })
	t.Setenv("HOME", base)
	dir := filepath.Join(base, strings.Repeat("a-very-long-user-name", 3), "Library", "Application Support", "switchboard", "hostd", "0123456789abcdef")
	if p := SocketPath(dir); len(p) >= 104 {
		t.Fatalf("socket path of %d bytes: %s", len(p), p)
	}
	go NewServer(dir, "").Serve()
	for deadline := time.Now().Add(5 * time.Second); ; time.Sleep(20 * time.Millisecond) {
		c, err := net.Dial("unix", SocketPath(dir))
		if err == nil {
			c.Close()
			return
		}
		if time.Now().After(deadline) {
			t.Fatalf("no daemon on %s: %v", SocketPath(dir), err)
		}
	}
}

func TestAToolCallGoesToTheSwitchboardThatOwnsItsSession(t *testing.T) {
	s := NewServer(t.TempDir(), "test")
	mine, other := &sconn{s: s}, &sconn{s: s}
	s.conns[mine], s.conns[other] = struct{}{}, struct{}{}
	s.procs["p1"] = &sproc{id: "p1", note: "tokmine", conn: mine}
	mine.relay, other.relay = true, true
	s.relayTo = other
	if got := s.relayConnFor("/mcp/tokmine"); got != mine {
		t.Fatal("a tool call went to the Switchboard that asked for the relay last, not the one that owns the session")
	}
	s.procs["p1"].conn = nil
	if got := s.relayConnFor("/mcp/tokmine"); got != nil {
		t.Fatal("a tool call of a session whose Switchboard is away went to another one")
	}
}

func TestASocketPathTooLongForItsFolderStaysInTheUsersHome(t *testing.T) {
	home, err := os.MkdirTemp("/tmp", testDirPrefix)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { os.RemoveAll(home) })
	t.Setenv("HOME", home)
	dir := filepath.Join(home, strings.Repeat("x", 120))
	p := SocketPath(dir)
	if !strings.HasPrefix(p, home+"/") || len(p) >= 104 {
		t.Fatalf("socket path %s", p)
	}
	if err := socketDir(p); err != nil {
		t.Fatal(err)
	}
}

func TestALongReplayOfOneProcessDoesNotHoldTheDaemon(t *testing.T) {
	dir := t.TempDir()
	_ = os.MkdirAll(filepath.Join(dir, "logs"), 0o700)
	s := NewServer(dir, "test")
	res, err := s.start(nil, host.Spec{Argv: []string{"sh", "-c", "cat > /dev/null"}})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { s.forget(res.Proc) })
	p := s.proc(res.Proc)
	p.mu.Lock()
	locked := true
	t.Cleanup(func() {
		if locked {
			p.mu.Unlock()
		}
	})
	go s.reapOnce()
	go s.list()
	time.Sleep(200 * time.Millisecond)
	got := make(chan struct{})
	go func() { s.proc(res.Proc); close(got) }()
	select {
	case <-got:
	case <-time.After(3 * time.Second):
		t.Fatal("the daemon waits on one process's replay")
	}
	p.mu.Unlock()
	locked = false
}

func TestAProcessForgottenWhileItStartsIsEnded(t *testing.T) {
	dir := t.TempDir()
	_ = os.MkdirAll(filepath.Join(dir, "logs"), 0o700)
	s := NewServer(dir, "test")
	marker := filepath.Join(t.TempDir(), "ran")
	t.Cleanup(func() { _ = exec.Command("pkill", "-f", marker).Run() })
	beforeStart = func(id string) { s.forget(id) }
	t.Cleanup(func() { beforeStart = nil })
	if _, err := s.start(nil, host.Spec{Argv: []string{"sh", "-c", `touch "$0"; while :; do sleep 1; done`, marker}}); err == nil {
		t.Fatal("a start whose entry was forgotten reported success")
	}
	for deadline := time.Now().Add(5 * time.Second); ; time.Sleep(50 * time.Millisecond) {
		out, _ := exec.Command("pgrep", "-f", marker).Output()
		if len(out) == 0 {
			return
		}
		if time.Now().After(deadline) {
			t.Fatalf("the process still runs with nothing tracking it: %s", out)
		}
	}
}
