package main

import (
	"context"
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"testing"

	"switchboard/host"
)

type slowStat struct{ host.Local }

func (*slowStat) Name() string  { return "slow" }
func (*slowStat) IsLocal() bool { return false }
func (*slowStat) Stat(context.Context, string) (host.FileInfo, error) {
	return host.FileInfo{}, errors.New("the host did not answer in 2m0s")
}

func TestSendingARepoToAFolderThatCannotBeCheckedTouchesNothing(t *testing.T) {
	h := newHub(nil, "")
	h.UpdateSettings(func(s *Settings) { s.Hosts = []HostConfig{{Name: "slow", Kind: "ssh", Target: "x"}} })
	hosts.put(&slowStat{})
	t.Cleanup(func() { hosts.drop("slow") })
	src := t.TempDir()
	if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: src, Argv: []string{"sh", "-c",
		`git init -q -b main && git config user.email t@t && git config user.name t && echo a > f && git add f && git commit -qm init`}}); err != nil {
		t.Fatal(err)
	}
	dest := t.TempDir()
	mine := filepath.Join(dest, "mine.txt")
	_ = os.WriteFile(mine, []byte("keep me"), 0o600)
	if err := h.SendRepo("slow", src, dest); err == nil {
		t.Fatal("sent into a folder whose existence could not be checked")
	}
	if b, err := os.ReadFile(mine); err != nil || string(b) != "keep me" {
		t.Fatalf("the existing folder was touched: %q %v", b, err)
	}
	if _, err := os.Stat(filepath.Join(dest, ".git")); err == nil {
		t.Fatal("git init ran in the existing folder")
	}
}

type noInit struct{ host.Local }

func (*noInit) Name() string  { return "noinit" }
func (*noInit) IsLocal() bool { return false }
func (*noInit) Stat(context.Context, string) (host.FileInfo, error) {
	return host.FileInfo{}, fs.ErrNotExist
}
func (*noInit) Run(context.Context, host.Cmd) (host.Result, error) {
	return host.Result{}, errors.New("the host did not answer")
}

func TestSendingFromADetachedHeadLeavesNoBranchBehind(t *testing.T) {
	h := newHub(nil, "")
	h.UpdateSettings(func(s *Settings) { s.Hosts = []HostConfig{{Name: "noinit", Kind: "ssh", Target: "x"}} })
	hosts.put(&noInit{})
	t.Cleanup(func() { hosts.drop("noinit") })
	src := t.TempDir()
	if _, err := host.Output(context.Background(), &host.Local{}, host.Cmd{Dir: src, Argv: []string{"sh", "-c",
		`git init -q -b main && git -c user.email=t@t -c user.name=t commit -q --allow-empty -m init && git checkout -q --detach`}}); err != nil {
		t.Fatal(err)
	}
	if err := h.SendRepo("noinit", src, "/srv/new"); err == nil {
		t.Fatal("a send to a host that runs nothing succeeded")
	}
	out, _ := git(src, nil, "branch", "--list", "switchboard/sent-*")
	if out != "" {
		t.Fatalf("the send left %q in the clone", out)
	}
}
