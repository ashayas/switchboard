package main

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"time"
)

func (v *View) largePaste(a *Agent) func(string) string {
	return func(text string) string {
		size := megabytes(len(text))
		if m := a.Snapshot().Meta; m.Host != "" || m.Cloud != nil {
			v.toast(fmt.Sprintf("The paste is %s. This session runs on another machine and can't read a file saved here, so nothing was pasted.", size))
			return ""
		}
		p, err := savePaste(text, time.Now())
		if err != nil {
			v.toast("Couldn't save the paste to a file: " + err.Error())
			return ""
		}
		return pasteRef(p, text)
	}
}

func pasteRef(path, text string) string {
	lines := strings.Count(strings.TrimSuffix(text, "\n"), "\n") + 1
	return fmt.Sprintf("@%s (pasted text, %s, %d lines) ", path, megabytes(len(text)), lines)
}

func savePaste(text string, at time.Time) (string, error) {
	dir := filepath.Join(os.TempDir(), "switchboard-pastes")
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return "", err
	}
	f, err := os.CreateTemp(dir, "paste-"+at.Format("20060102-150405")+"-*.txt")
	if err != nil {
		return "", err
	}
	if _, err := f.WriteString(text); err != nil {
		f.Close()
		return "", err
	}
	return f.Name(), f.Close()
}
