package sys

import (
	"context"
	"os"
	"os/exec"
	"strconv"
	"sync"
	"syscall"
	"time"
	"unsafe"

	"golang.org/x/sys/windows"
)

func noWindow(cmd *exec.Cmd) *exec.Cmd {
	cmd.SysProcAttr = &syscall.SysProcAttr{HideWindow: true, CreationFlags: windows.CREATE_NO_WINDOW}
	return cmd
}

func Command(name string, args ...string) *exec.Cmd {
	return noWindow(exec.Command(name, args...))
}

func CommandContext(ctx context.Context, name string, args ...string) *exec.Cmd {
	return noWindow(exec.CommandContext(ctx, name, args...))
}

var (
	jobMu sync.Mutex
	jobs  = map[*os.Process]windows.Handle{}
)

func StartProcess(cmd *exec.Cmd, low bool) error {
	if low {
		if cmd.SysProcAttr == nil {
			noWindow(cmd)
		}
		cmd.SysProcAttr.CreationFlags |= windows.BELOW_NORMAL_PRIORITY_CLASS
	}
	if err := cmd.Start(); err != nil {
		return err
	}
	if job, err := jobFor(cmd.Process); err == nil {
		jobMu.Lock()
		jobs[cmd.Process] = job
		jobMu.Unlock()
	}
	return nil
}

func jobFor(p *os.Process) (windows.Handle, error) {
	job, err := windows.CreateJobObject(nil, nil)
	if err != nil {
		return 0, err
	}
	info := windows.JOBOBJECT_EXTENDED_LIMIT_INFORMATION{
		BasicLimitInformation: windows.JOBOBJECT_BASIC_LIMIT_INFORMATION{LimitFlags: windows.JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE},
	}
	if _, err := windows.SetInformationJobObject(job, windows.JobObjectExtendedLimitInformation,
		uintptr(unsafe.Pointer(&info)), uint32(unsafe.Sizeof(info))); err != nil {
		windows.CloseHandle(job)
		return 0, err
	}
	h, err := windows.OpenProcess(windows.PROCESS_SET_QUOTA|windows.PROCESS_TERMINATE, false, uint32(p.Pid))
	if err != nil {
		windows.CloseHandle(job)
		return 0, err
	}
	defer windows.CloseHandle(h)
	if err := windows.AssignProcessToJobObject(job, h); err != nil {
		windows.CloseHandle(job)
		return 0, err
	}
	return job, nil
}

func KillTree(p *os.Process) {
	EndTrees([]*os.Process{p}, 0)
}

func EndTrees(ps []*os.Process, grace time.Duration) {
	for _, p := range ps {
		jobMu.Lock()
		job, ok := jobs[p]
		delete(jobs, p)
		jobMu.Unlock()
		if ok {
			_ = windows.TerminateJobObject(job, 1)
			windows.CloseHandle(job)
		} else if Command("taskkill", "/T", "/F", "/PID", strconv.Itoa(p.Pid)).Run() != nil {
			_ = p.Kill()
		}
	}
}
