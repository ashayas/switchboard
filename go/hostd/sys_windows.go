package hostd

import "os"

import "os/exec"

func umask(int) int { return 0 }

func newSession(*exec.Cmd) {}

func ignoreHup() {}

func lockDir(string) (*os.File, error) { return nil, nil }

func ownedByMe(os.FileInfo) bool { return true }
