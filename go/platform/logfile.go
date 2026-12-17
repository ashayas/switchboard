package platform

import (
	"os"
	"path/filepath"
)

func openLog(p string, ownDir bool) *os.File {
	if err := os.MkdirAll(filepath.Dir(p), 0o700); err != nil {
		return nil
	}
	if ownDir {
		_ = os.Chmod(filepath.Dir(p), 0o700)
	}
	if st, err := os.Stat(p); err == nil && st.Size() > 8<<20 {
		os.Rename(p, p+".1")
	}
	f, err := os.OpenFile(p, os.O_CREATE|os.O_WRONLY|os.O_APPEND, 0o600)
	if err != nil {
		return nil
	}
	_ = f.Chmod(0o600)
	return f
}

func LogPath() string { return logPath() }
