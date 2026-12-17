package platform

import (
	"os/exec"
	"syscall"

	"golang.org/x/sys/windows"
)

func startNewCopy(exe string, args, env []string) (*exec.Cmd, error) {
	outsideJob := exec.Command(exe, args...)
	outsideJob.Env = env
	outsideJob.SysProcAttr = &syscall.SysProcAttr{CreationFlags: windows.CREATE_NEW_PROCESS_GROUP | windows.CREATE_BREAKAWAY_FROM_JOB}
	if err := outsideJob.Start(); err == nil {
		return outsideJob, nil
	}
	inJob := exec.Command(exe, args...)
	inJob.Env = env
	inJob.SysProcAttr = &syscall.SysProcAttr{CreationFlags: windows.CREATE_NEW_PROCESS_GROUP}
	return inJob, inJob.Start()
}
