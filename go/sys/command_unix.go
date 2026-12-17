//go:build !windows

package sys

import (
	"context"
	"os"
	"os/exec"
	"syscall"
	"time"
)

func Command(name string, args ...string) *exec.Cmd {
	return exec.Command(name, args...)
}

func CommandContext(ctx context.Context, name string, args ...string) *exec.Cmd {
	return exec.CommandContext(ctx, name, args...)
}

func StartProcess(cmd *exec.Cmd, low bool) error {
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	if err := cmd.Start(); err != nil {
		return err
	}
	if low {
		_ = syscall.Setpriority(syscall.PRIO_PROCESS, cmd.Process.Pid, 10)
	}
	return nil
}

type procEntry struct {
	ppid, pgid int
	zombie     bool
}

func KillTree(p *os.Process) {
	EndTrees([]*os.Process{p}, 0)
}

func EndTrees(ps []*os.Process, grace time.Duration) {
	if len(ps) == 0 {
		return
	}
	tree := map[int]bool{}
	for _, p := range ps {
		tree[p.Pid] = true
	}
	own := syscall.Getpgrp()
	termed := map[int]bool{}
	deadline := time.Now().Add(grace)
	for {
		live := liveTree(tree)
		if len(live) == 0 {
			return
		}
		sig := syscall.SIGTERM
		if !time.Now().Before(deadline) {
			sig = syscall.SIGKILL
		}
		for pid, pgid := range live {
			switch {
			case pgid <= 1 || pgid == own:
				if sig == syscall.SIGKILL || !termed[-pid] {
					termed[-pid] = true
					_ = syscall.Kill(pid, sig)
				}
			case sig == syscall.SIGKILL || !termed[pgid]:
				termed[pgid] = true
				_ = syscall.Kill(-pgid, sig)
			}
		}
		if sig == syscall.SIGKILL {
			return
		}
		time.Sleep(20 * time.Millisecond)
	}
}

func liveTree(tree map[int]bool) map[int]int {
	table := processTable()
	live := map[int]int{}
	if table == nil {
		for pid := range tree {
			if syscall.Kill(pid, 0) == nil {
				live[pid] = pid
			}
		}
		return live
	}
	for grew := true; grew; {
		grew = false
		for pid, e := range table {
			if !tree[pid] && tree[e.ppid] {
				tree[pid], grew = true, true
			}
		}
	}
	for pid := range tree {
		if e, ok := table[pid]; ok && !e.zombie {
			live[pid] = e.pgid
		}
	}
	return live
}
