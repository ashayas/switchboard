//go:build darwin || linux

package sys

import (
	"os"
	"os/exec"
	"syscall"

	"golang.org/x/sys/unix"
)

type Terminal struct {
	*os.File
	cmd *exec.Cmd
}

func StartTerminal(argv []string, dir string, env []string) (*Terminal, error) {
	m, s, err := openPTY()
	if err != nil {
		return nil, err
	}
	defer s.Close()
	_ = unix.IoctlSetWinsize(int(m.Fd()), unix.TIOCSWINSZ, &unix.Winsize{Row: termRows, Col: termCols})
	cmd := exec.Command(argv[0], argv[1:]...)
	cmd.Dir, cmd.Env = dir, env
	cmd.Stdin, cmd.Stdout, cmd.Stderr = s, s, s
	cmd.SysProcAttr = &syscall.SysProcAttr{Setsid: true, Setctty: true}
	if err := cmd.Start(); err != nil {
		m.Close()
		return nil, err
	}
	return &Terminal{File: m, cmd: cmd}, nil
}

func (t *Terminal) Wait() error { return t.cmd.Wait() }

func (t *Terminal) Kill() error { return t.cmd.Process.Kill() }
