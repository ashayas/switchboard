package main

import (
	"context"
	"os"
	"path/filepath"
	"sync"

	"switchboard/host"
	"switchboard/hostd"
	"switchboard/platform"
	"switchboard/repo"
)

type hostSet struct {
	mu      sync.Mutex
	m       map[string]host.Host
	retired map[string]*hostd.Host
}

var hosts = &hostSet{m: map[string]host.Host{"": &host.Local{}}}

func (s *hostSet) get(name string) host.Host {
	s.mu.Lock()
	defer s.mu.Unlock()
	if h, ok := s.m[name]; ok {
		return h
	}
	return missingHost{name: name}
}

func (s *hostSet) put(h host.Host) {
	name := h.Name()
	s.mu.Lock()
	old := s.m[name]
	s.m[name] = h
	prev, _ := old.(*hostd.Host)
	if prev == nil {
		prev = s.retired[name]
	}
	next, _ := h.(*hostd.Host)
	switch {
	case next != nil:
		delete(s.retired, name)
	case prev != nil:
		s.retire(name, prev)
	}
	s.mu.Unlock()
	if next != nil && prev != nil && prev != next {
		next.Inherit(prev)
	}
	if c, ok := old.(host.Closer); ok && old != h {
		c.Close()
	}
}

func (s *hostSet) drop(name string) {
	s.mu.Lock()
	old := s.m[name]
	delete(s.m, name)
	if prev, ok := old.(*hostd.Host); ok {
		s.retire(name, prev)
	}
	s.mu.Unlock()
	if c, ok := old.(host.Closer); ok {
		c.Close()
	}
}

func (s *hostSet) closeAll() {
	s.mu.Lock()
	var all []host.Closer
	for _, h := range s.m {
		if c, ok := h.(host.Closer); ok {
			all = append(all, c)
		}
	}
	s.mu.Unlock()
	for _, c := range all {
		c.Close()
	}
}

func (s *hostSet) retire(name string, h *hostd.Host) {
	if s.retired == nil {
		s.retired = map[string]*hostd.Host{}
	}
	s.retired[name] = h
}

func (s *hostSet) all() []host.Host {
	s.mu.Lock()
	defer s.mu.Unlock()
	out := make([]host.Host, 0, len(s.m))
	for _, h := range s.m {
		out = append(out, h)
	}
	return out
}

func opsOn(name string) repo.Ops { return repo.For(hosts.get(name)) }

func metaOps(m Meta) repo.Ops { return opsOn(m.Host) }

func wt(m Meta) repo.Worktree {
	return repo.Worktree{Cwd: m.Cwd, Repo: m.Repo, Worktree: m.Worktree, Branch: m.WorkBranch, Ignored: m.SetupIgnored}
}

func git(dir string, env []string, args ...string) (string, error) {
	return opsOn("").Git(dir, env, args...)
}

func repoRoot(on, dir string) string { return opsOn(on).Root(dir) }

func slug(s string) string { return repo.Slug(s) }

func worktreeHome(on string) string {
	if on == "" {
		base, err := platform.DataDir()
		if err != nil {
			base = os.TempDir()
		}
		return filepath.Join(base, "switchboard", "worktrees")
	}
	info, err := hosts.get(on).Info(context.Background())
	if err != nil || info.Data == "" {
		return ""
	}
	return info.Data + "/switchboard/worktrees"
}

func addWorktree(on, dir, home, name string) (path, branch string, err error) {
	a, err := opsOn(on).AddWorktree(dir, home, name, "")
	return a.Path, a.Branch, err
}

func worktreeTop(m Meta) string { return repo.WorktreeTop(metaOps(m), wt(m)) }

func worktreeLeftovers(m Meta) (string, error) { return metaOps(m).Leftovers(wt(m)) }

func mergeConflicts(m Meta) ([]string, error) { return metaOps(m).Conflicts(wt(m)) }

func removeWorktree(m Meta) error { return metaOps(m).RemoveWorktree(wt(m)) }

func nameSome(names []string, n int) string { return repo.NameSome(names, n) }

func checkpointRef(id string, n int) string { return repo.CheckpointRef(id, n) }

func checkpoint(on, dir, ref string) (string, error) { return opsOn(on).Checkpoint(dir, ref) }

func restoreCheckpoint(on, dir, sha string) error { return opsOn(on).Restore(dir, sha) }

func dropCheckpoints(on, dir, id string) { opsOn(on).DropCheckpoints(dir, id) }

func projectFiles(on, dir string) []string { return opsOn(on).Files(dir) }

type missingHost struct {
	host.Offline
	name string
}

func (m missingHost) Name() string { return m.name }
