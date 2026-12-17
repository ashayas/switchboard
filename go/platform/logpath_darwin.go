package platform

import (
	"os"
	"path/filepath"
)

const ownLogDir = false

func logPath() string {
	home, err := os.UserHomeDir()
	if err != nil {
		return ""
	}
	return filepath.Join(home, "Library", "Logs", "Switchboard.log")
}
