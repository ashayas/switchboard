package host

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func fakeDevcontainer(t *testing.T) (dir string, runs func() int) {
	dir = t.TempDir()
	write := func(name, body string) {
		if err := os.WriteFile(filepath.Join(dir, name), []byte("#!/bin/sh\n"+body), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	write("devcontainer", `echo run >> "`+dir+`/runs"
if [ "$(cat "`+dir+`/ok")" = 1 ]; then echo '{"outcome":"success","containerId":"c1","remoteUser":"u","remoteWorkspaceFolder":"/w"}'; else echo '{"outcome":"error","message":"build failed"}'; exit 1; fi
`)
	write("docker", `cat "`+dir+`/running"
`)
	write("ok", "")
	write("running", "")
	t.Setenv("PATH", dir+":"+os.Getenv("PATH"))
	return dir, func() int {
		b, _ := os.ReadFile(filepath.Join(dir, "runs"))
		return strings.Count(string(b), "run")
	}
}

func setFile(t *testing.T, dir, name, s string) {
	if err := os.WriteFile(filepath.Join(dir, name), []byte(s), 0o644); err != nil {
		t.Fatal(err)
	}
}

func TestADevContainerIsBroughtUpOnlyAtTheStartAndWhenTheUserAsks(t *testing.T) {
	old := DockerCheckEvery
	DockerCheckEvery = 50 * time.Millisecond
	t.Cleanup(func() { DockerCheckEvery = old })
	dir, runs := fakeDevcontainer(t)
	setFile(t, dir, "ok", "0")
	d := NewDocker("dc", "", "", "", t.TempDir())
	d.Begin()
	t.Cleanup(d.Close)
	time.Sleep(500 * time.Millisecond)
	if n := runs(); n != 1 {
		t.Fatalf("a failing devcontainer up ran %d times without a reconnect", n)
	}
	if d.State() == Connected {
		t.Fatal("connected after a failed up")
	}

	setFile(t, dir, "ok", "1")
	setFile(t, dir, "running", "true\n")
	d.Reconnect()
	time.Sleep(300 * time.Millisecond)
	if n := runs(); n != 1 {
		t.Fatalf("a reconnect after a wake ran devcontainer up (%d runs)", n)
	}
	d.BringUp()
	deadline := time.Now().Add(5 * time.Second)
	for d.State() != Connected {
		if time.Now().After(deadline) {
			t.Fatalf("not connected after a reconnect: %s", d.LastError())
		}
		time.Sleep(10 * time.Millisecond)
	}

	setFile(t, dir, "running", "false\n")
	time.Sleep(500 * time.Millisecond)
	d.Reconnect()
	time.Sleep(300 * time.Millisecond)
	if n := runs(); n != 2 {
		t.Fatalf("devcontainer up ran %d times; a stopped container was brought back up", n)
	}
	if d.State() == Connected {
		t.Fatal("connected to a stopped container")
	}
}

func TestTheUserADevContainerReportsIsReadSafelyWhileCommandsAreBuilt(t *testing.T) {
	dir, _ := fakeDevcontainer(t)
	setFile(t, dir, "ok", "1")
	setFile(t, dir, "running", "true\n")
	d := NewDocker("heart-of-gold", "", "", "", t.TempDir())
	done := make(chan error)
	go func() { done <- d.Up(t.Context()) }()
	for up := false; !up; {
		select {
		case err := <-done:
			if err != nil {
				t.Fatal(err)
			}
			up = true
		default:
			d.Command("true")
			d.Terminal("")
		}
	}
	if got := strings.Join(d.Command("true"), " "); !strings.Contains(got, "-u u c1") {
		t.Fatalf("command after up: %s", got)
	}
}
