package platform

import (
	"bufio"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
)

func listening() map[string]int {
	out := map[string]int{}
	for _, f := range []string{"/proc/net/tcp", "/proc/net/tcp6"} {
		fh, err := os.Open(f)
		if err != nil {
			continue
		}
		sc := bufio.NewScanner(fh)
		for sc.Scan() {
			fs := strings.Fields(sc.Text())
			if len(fs) < 10 || fs[3] != "0A" {
				continue
			}
			_, hexPort, ok := strings.Cut(fs[1], ":")
			if p, err := strconv.ParseInt(hexPort, 16, 32); ok && err == nil {
				out[fs[9]] = int(p)
			}
		}
		fh.Close()
	}
	return out
}

func ServersIn(dir string) ([]Server, error) {
	dir = resolved(dir)
	entries, err := os.ReadDir("/proc")
	if err != nil {
		return nil, err
	}
	var socks map[string]int
	var out []Server
	for _, e := range entries {
		pid, err := strconv.Atoi(e.Name())
		if err != nil {
			continue
		}
		base := filepath.Join("/proc", e.Name())
		cwd, err := os.Readlink(filepath.Join(base, "cwd"))
		if err != nil || !under(dir, cwd) {
			continue
		}
		fds, err := os.ReadDir(filepath.Join(base, "fd"))
		if err != nil {
			continue
		}
		if socks == nil {
			socks = listening()
		}
		comm, _ := os.ReadFile(filepath.Join(base, "comm"))
		seen := map[int]bool{}
		for _, fd := range fds {
			l, err := os.Readlink(filepath.Join(base, "fd", fd.Name()))
			inode, ok := strings.CutPrefix(l, "socket:[")
			if err != nil || !ok {
				continue
			}
			if p, ok := socks[strings.TrimSuffix(inode, "]")]; ok && !seen[p] {
				seen[p] = true
				out = append(out, Server{Pid: pid, Name: strings.TrimSpace(string(comm)), Port: p})
			}
		}
	}
	slices.SortFunc(out, func(a, b Server) int { return a.Port - b.Port })
	return out, nil
}
