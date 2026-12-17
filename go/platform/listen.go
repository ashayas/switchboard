package platform

import (
	"path/filepath"
	"strings"
)

type Server struct {
	Pid  int
	Name string
	Port int
}

func resolved(dir string) string {
	if r, err := filepath.EvalSymlinks(dir); err == nil {
		return r
	}
	return filepath.Clean(dir)
}

func under(dir, cwd string) bool {
	cwd = filepath.Clean(cwd)
	return cwd == dir || strings.HasPrefix(cwd, dir+string(filepath.Separator))
}
