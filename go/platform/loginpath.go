//go:build !windows

package platform

import (
	"context"
	"errors"
	"log"
	"os"
	"os/exec"
	"strings"
	"syscall"
	"time"
)

const pathMark = "__switchboard_path__"

var loginPathTimeout = 5 * time.Second

func loginPath(shell string) string {
	ctx, cancel := context.WithTimeout(context.Background(), loginPathTimeout)
	defer cancel()
	cmd := exec.CommandContext(ctx, shell, "-ilc", `printf '`+pathMark+`%s`+pathMark+`' "$PATH"`)
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	cmd.Cancel = func() error { return syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL) }
	cmd.WaitDelay = time.Second
	out, err := cmd.Output()
	if errors.Is(ctx.Err(), context.DeadlineExceeded) {
		log.Printf("reading PATH from %s -ilc took over %s; using %s", shell, loginPathTimeout, os.Getenv("PATH"))
		return ""
	}
	if err != nil && !errors.Is(err, exec.ErrWaitDelay) {
		return ""
	}
	parts := strings.Split(string(out), pathMark)
	if len(parts) < 3 {
		return ""
	}
	return parts[len(parts)-2]
}

func usePathFromLoginShell(fallback string) {
	shell := os.Getenv("SHELL")
	if shell == "" {
		shell = fallback
	}
	if p := loginPath(shell); p != "" {
		os.Setenv("PATH", p)
	}
}
