package host

import (
	"context"
	"os"
	"os/exec"
	"syscall"
)

func ownGroup(*exec.Cmd) {}

func shellCmd(ctx context.Context, script string) *exec.Cmd {
	cmd := exec.CommandContext(ctx, "cmd")
	cmd.SysProcAttr = &syscall.SysProcAttr{CmdLine: `cmd /d /s /c "` + script + `"`}
	return cmd
}

func ownedByMe(os.FileInfo) bool { return true }

func processAlive(int) bool { return true }
