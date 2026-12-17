//go:build !darwin && !linux && !windows

package sys

import "os"

type Terminal struct{ *os.File }

func StartTerminal([]string, string, []string) (*Terminal, error) { return nil, ErrNoTerminal }

func (t *Terminal) Wait() error { return ErrNoTerminal }

func (t *Terminal) Kill() error { return ErrNoTerminal }
