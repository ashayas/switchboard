//go:build !windows

package main

import (
	"context"
	"errors"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"

	"switchboard/host"
	"switchboard/hostd"
)

func alive(pid int) bool {
	return !errors.Is(syscall.Kill(pid, 0), syscall.ESRCH)
}

func readPid(t *testing.T, path string) int {
	t.Helper()
	deadline := time.Now().Add(10 * time.Second)
	for time.Now().Before(deadline) {
		if b, err := os.ReadFile(path); err == nil && strings.HasSuffix(string(b), "\n") {
			pid, err := strconv.Atoi(strings.TrimSpace(string(b)))
			if err == nil {
				return pid
			}
		}
		time.Sleep(20 * time.Millisecond)
	}
	t.Fatalf("%s was never written", path)
	return 0
}

func goneWithin(pid int, d time.Duration) bool {
	deadline := time.Now().Add(d)
	for alive(pid) {
		if time.Now().After(deadline) {
			return false
		}
		time.Sleep(20 * time.Millisecond)
	}
	return true
}

func writeFake(t *testing.T, dir, script string) string {
	t.Helper()
	bin := filepath.Join(dir, "claude")
	if err := os.WriteFile(bin, []byte("#!/bin/sh\n"+script), 0o755); err != nil {
		t.Fatal(err)
	}
	return bin
}

func TestQuittingMidTurnEndsTheAgentAndEveryCommandItStartedPromptly(t *testing.T) {
	dir := t.TempDir()
	bin := writeFake(t, dir, "trap '' TERM\n"+
		"sleep 600 &\necho $! > "+dir+"/tool\n"+
		"perl -e 'use POSIX; POSIX::setsid(); $SIG{TERM} = \"IGNORE\"; exec @ARGV' sleep 601 &\necho $! > "+dir+"/detached\n"+
		"echo $$ > "+dir+"/agent\ncat > /dev/null\nwait\n")
	h := newHub(map[string]string{"claude": bin}, "")
	a, err := h.New(Meta{Cwd: dir, Mode: "default"}, false)
	if err != nil {
		t.Fatal(err)
	}
	go a.Send("compute the question to the ultimate answer")
	pids := map[string]int{}
	for _, name := range []string{"agent", "tool", "detached"} {
		pids[name] = readPid(t, filepath.Join(dir, name))
	}
	t.Cleanup(func() {
		for _, pid := range pids {
			_ = syscall.Kill(pid, syscall.SIGKILL)
		}
	})

	start := time.Now()
	h.StopAll()
	if took := time.Since(start); took > 3*time.Second {
		t.Fatalf("StopAll took %s", took)
	}
	for name, pid := range pids {
		if !goneWithin(pid, 200*time.Millisecond) {
			t.Errorf("the %s process %d is still running after quit", name, pid)
		}
	}
}

func TestQuittingEndsAModelProbeThatHasNotAnswered(t *testing.T) {
	dir := t.TempDir()
	bin := writeFake(t, dir, "echo $$ > "+dir+"/probe\nexec sleep 600\n")
	h := newHub(map[string]string{"claude": bin}, "")
	go h.loadClaudeModels()
	probe := readPid(t, filepath.Join(dir, "probe"))
	t.Cleanup(func() { _ = syscall.Kill(probe, syscall.SIGKILL) })

	start := time.Now()
	h.StopAll()
	if took := time.Since(start); took > 3*time.Second {
		t.Fatalf("StopAll took %s", took)
	}
	if !goneWithin(probe, 200*time.Millisecond) {
		t.Fatalf("the model probe %d is still running after quit", probe)
	}
}

func TestQuittingWithNothingRunningIsImmediate(t *testing.T) {
	h := newHub(map[string]string{"claude": "true"}, "")
	start := time.Now()
	h.StopAll()
	if took := time.Since(start); took > 100*time.Millisecond {
		t.Fatalf("StopAll took %s with nothing running", took)
	}
}

type slowKillHost struct{ switchHost }

func (s *slowKillHost) Start(sp host.Spec, onLine func([]byte)) (host.Proc, error) {
	p, err := s.switchHost.Start(sp, onLine)
	if err != nil {
		return nil, err
	}
	return slowKill{p}, nil
}

type slowKill struct{ host.Proc }

func (p slowKill) Kill() {
	time.Sleep(time.Second)
	p.Proc.Kill()
}

func sleeperOn(t *testing.T, h *Hub, on string, titles ...string) map[string]int {
	t.Helper()
	bin := t.TempDir()
	writeFake(t, bin, "case \"$*\" in *stream-json*) ;; *) exit 0 ;; esac\necho $$ > pid\nexec sleep 600\n")
	h.UpdateSettings(func(s *Settings) {
		s.Hosts = []HostConfig{{Name: on, Kind: "ssh", Target: "x", Accounts: []Account{{Name: "fake", Env: map[string]string{"PATH": bin + ":/usr/bin:/bin"}}}}}
	})
	pids := map[string]int{}
	for _, title := range titles {
		cwd := t.TempDir()
		a, err := h.New(Meta{Title: title, Cwd: cwd, Host: on, Account: "fake", Mode: "default"}, false)
		if err != nil {
			t.Fatal(err)
		}
		go a.Send("what do you get if you multiply six by nine")
		pids[title] = readPid(t, filepath.Join(cwd, "pid"))
	}
	t.Cleanup(func() {
		for _, pid := range pids {
			_ = syscall.Kill(pid, syscall.SIGKILL)
		}
	})
	return pids
}

func TestQuittingEndsSessionsOnASlowHostTogetherNotOneAfterAnother(t *testing.T) {
	sh := &slowKillHost{switchHost{name: "magrathea", st: host.Connected}}
	hosts.put(sh)
	t.Cleanup(func() { hosts.drop("magrathea") })
	h := newHub(nil, "")
	pids := sleeperOn(t, h, "magrathea", "arthur", "ford", "trillian")

	start := time.Now()
	h.StopAll()
	if took := time.Since(start); took > 2*time.Second {
		t.Fatalf("StopAll took %s for three sessions", took)
	}
	for name, pid := range pids {
		if !goneWithin(pid, time.Second) {
			t.Errorf("%s's process %d is still running after quit", name, pid)
		}
	}
}

func TestASessionStoppedJustBeforeQuittingEndsOnAHostThatKeepsTheOthers(t *testing.T) {
	hh := localHelperHost(t, "heart-of-gold")
	h := newHub(nil, "")
	pids := sleeperOn(t, h, "heart-of-gold", "zaphod", "marvin")
	waitFor(t, h.Agents()[0], "the session's helper process", func(s Snapshot) bool { return s.Meta.HostProc != "" })
	waitFor(t, h.Agents()[1], "the session's helper process", func(s Snapshot) bool { return s.Meta.HostProc != "" })
	for _, a := range h.Agents() {
		if a.Snapshot().Meta.Title == "zaphod" {
			a.Stop()
		}
	}
	h.StopAll()
	if !goneWithin(pids["zaphod"], 2*time.Second) {
		t.Fatalf("the stopped session's process %d still runs on %s", pids["zaphod"], hh.Name())
	}
	if !alive(pids["marvin"]) {
		t.Fatal("the session the host keeps was ended")
	}
}

func localHelperHost(t *testing.T, name string) *hostd.Host {
	t.Helper()
	bin := filepath.Join(t.TempDir(), "switchboard-hostd")
	if out, err := exec.Command("go", "build", "-o", bin, "./cmd/switchboard-hostd").CombinedOutput(); err != nil {
		t.Fatalf("build the helper: %v\n%s", err, out)
	}
	dir, err := os.MkdirTemp("/tmp", "sbq")
	if err != nil {
		t.Fatal(err)
	}
	dial := func(ctx context.Context) (io.ReadWriteCloser, error) {
		cmd := exec.Command(bin, "connect", dir)
		in, _ := cmd.StdinPipe()
		out, _ := cmd.StdoutPipe()
		if err := cmd.Start(); err != nil {
			return nil, err
		}
		return helperPipe{cmd, out, in}, nil
	}
	data, _ := os.ReadFile(bin)
	hh := hostd.NewHost(name, &host.Local{}, hostd.BuildOf(data), dial)
	hh.Begin()
	hosts.put(hh)
	t.Cleanup(func() {
		hosts.drop(name)
		hh.Close()
		_ = exec.Command("pkill", "-f", bin+" daemon "+dir).Run()
		os.RemoveAll(dir)
	})
	deadline := time.Now().Add(30 * time.Second)
	for hh.State() != host.Connected {
		if time.Now().After(deadline) {
			t.Fatalf("the helper did not connect: %s", hh.LastError())
		}
		time.Sleep(20 * time.Millisecond)
	}
	return hh
}

type helperPipe struct {
	cmd *exec.Cmd
	io.Reader
	io.WriteCloser
}

func (p helperPipe) Close() error {
	p.WriteCloser.Close()
	return p.cmd.Process.Kill()
}
