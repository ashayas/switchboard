package hostd

import (
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"
	"syscall"
	"testing"
)

var testDirPrefix = "sbhd" + strconv.Itoa(os.Getpid()) + "-"

func TestMain(m *testing.M) {
	endLeftDaemons()
	os.Exit(m.Run())
}

func endLeftDaemons() {
	dirs, _ := filepath.Glob("/tmp/sbhd*-*")
	if len(dirs) == 0 || runtime.GOOS == "windows" {
		return
	}
	out, _ := exec.Command("ps", "-Ao", "pid=,ppid=,args=").Output()
	type proc struct{ pid, ppid int }
	var procs []proc
	var args []string
	for _, line := range strings.Split(string(out), "\n") {
		f := strings.Fields(line)
		if len(f) < 3 {
			continue
		}
		pid, _ := strconv.Atoi(f[0])
		ppid, _ := strconv.Atoi(f[1])
		procs = append(procs, proc{pid, ppid})
		args = append(args, strings.Join(f[2:], " "))
	}
	for _, dir := range dirs {
		owner, _, _ := strings.Cut(strings.TrimPrefix(filepath.Base(dir), "sbhd"), "-")
		pid, err := strconv.Atoi(owner)
		if err != nil || sendSignal(pid, syscall.Signal(0)) == nil {
			continue
		}
		for i, p := range procs {
			if !strings.HasSuffix(args[i], " "+dir) {
				continue
			}
			for _, c := range procs {
				if c.ppid == p.pid {
					_ = sendSignal(c.pid, os.Kill)
				}
			}
			_ = sendSignal(p.pid, os.Kill)
		}
		_ = os.RemoveAll(dir)
	}
}

func sendSignal(pid int, sig os.Signal) error {
	p, err := os.FindProcess(pid)
	if err != nil {
		return err
	}
	return p.Signal(sig)
}
