package main

import (
	"path"
	"path/filepath"
	"strings"
)

func joinOn(on, dir, p string) string {
	if on == "" {
		if filepath.IsAbs(p) {
			return filepath.Clean(p)
		}
		return filepath.Join(dir, p)
	}
	if path.IsAbs(p) {
		return path.Clean(p)
	}
	return path.Join(dir, p)
}

func relOn(on, dir, p string) (string, bool) {
	if on == "" {
		r, err := filepath.Rel(dir, p)
		if err != nil || r == ".." || strings.HasPrefix(r, ".."+string(filepath.Separator)) {
			return "", false
		}
		return filepath.ToSlash(r), true
	}
	d, q := path.Clean(dir), path.Clean(p)
	switch {
	case q == d:
		return ".", true
	case d == "/":
		return strings.TrimPrefix(q, "/"), true
	case strings.HasPrefix(q, d+"/"):
		return q[len(d)+1:], true
	}
	return "", false
}

func cleanRemote(p string) string {
	if p == "" {
		return ""
	}
	return path.Clean(p)
}
