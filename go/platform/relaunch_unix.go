//go:build !windows

package platform

import (
	"os/exec"
	"syscall"
)

func startNewCopy(exe string, args, env []string) (*exec.Cmd, error) {
	cmd := exec.Command(exe, args...)
	cmd.Env = env
	cmd.SysProcAttr = &syscall.SysProcAttr{Setsid: true}
	return cmd, cmd.Start()
}
