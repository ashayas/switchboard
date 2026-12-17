package repo

import (
	"context"
	"maps"
	"path/filepath"
	"slices"
	"strings"

	"switchboard/host"
)

type WorkIn struct {
	Cwd         string              `json:"cwd"`
	Repo        string              `json:"repo,omitempty"`
	Worktree    string              `json:"worktree,omitempty"`
	WorkBranch  string              `json:"workBranch,omitempty"`
	Ignored     []string            `json:"ignored,omitempty"`
	Checkpoints []string            `json:"checkpoints,omitempty"`
	Touched     map[string]string   `json:"touched,omitempty"`
	Edited      []string            `json:"edited,omitempty"`
	Others      []map[string]string `json:"others,omitempty"`
}

type FileWork struct {
	Path   string `json:"path"`
	Status string `json:"status"`
}

type WorkOut struct {
	Folder    string     `json:"folder,omitempty"`
	Files     []FileWork `json:"files"`
	Merged    bool       `json:"merged"`
	Left      string     `json:"left,omitempty"`
	Conflicts []string   `json:"conflicts,omitempty"`
	Err       string     `json:"err,omitempty"`
}

func (d Direct) gitLines(dir, stdin string, args ...string) []string {
	c := host.Cmd{Argv: append([]string{"git", "-C", dir}, args...), Stdin: []byte(stdin)}
	if !d.H.IsLocal() {
		c.Timeout = remoteGitTimeout
	}
	r, err := d.H.Run(context.Background(), c)
	if err != nil || r.Code != 0 || r.Cut {
		return nil
	}
	return strings.Split(strings.TrimSuffix(string(r.Out), "\n"), "\n")
}

func (d Direct) workBlobs(top string, paths []string) map[string]string {
	var files []string
	for _, p := range paths {
		if st, err := d.H.Stat(context.Background(), filepath.Join(top, p)); err == nil && !st.Dir {
			files = append(files, p)
		}
	}
	blobs := map[string]string{}
	if len(files) == 0 {
		return blobs
	}
	lines := d.gitLines(top, strings.Join(files, "\n")+"\n", "hash-object", "--stdin-paths")
	if len(lines) != len(files) {
		return blobs
	}
	for i, p := range files {
		blobs[p] = lines[i]
	}
	return blobs
}

func (d Direct) blobsAt(top, rev string, paths []string) map[string]string {
	blobs := map[string]string{}
	if len(paths) == 0 {
		return blobs
	}
	var in strings.Builder
	for _, p := range paths {
		in.WriteString(rev + ":" + p + "\n")
	}
	lines := d.gitLines(top, in.String(), "cat-file", "--batch-check=%(objectname)")
	if len(lines) != len(paths) {
		return blobs
	}
	for i, p := range paths {
		// a missing or ambiguous name comes back as the name and a word, never a bare id
		if !strings.Contains(lines[i], " ") {
			blobs[p] = lines[i]
		}
	}
	return blobs
}

func (d Direct) blobAt(top, rev, path string) string {
	sha, _ := d.Git(top, nil, "rev-parse", "-q", "--verify", rev+":"+path)
	return sha
}

func (d Direct) committedSince(top, base, path, blob string) bool {
	if base == "" {
		return false
	}
	out, err := d.Git(top, nil, "log", "--format=%H", base+"..HEAD", "--", path)
	if err != nil || out == "" {
		return false
	}
	for _, c := range strings.Split(out, "\n") {
		if d.blobAt(top, c, path) == blob {
			return true
		}
	}
	return false
}

func (d Direct) HashEdits(cwd string, paths []string) map[string]string {
	top, err := d.Git(cwd, nil, "rev-parse", "--show-toplevel")
	if err != nil {
		return nil
	}
	var rs []string
	for _, p := range paths {
		if r := d.repoPath(top, cwd, p); r != "" {
			rs = append(rs, r)
		}
	}
	now := d.workBlobs(top, rs)
	blobs := map[string]string{}
	for _, r := range rs {
		blobs[r] = now[r]
	}
	return blobs
}

func (d Direct) shellEdits(top, base string, others []map[string]string) []string {
	tree, err := d.snapshotTree(top)
	if err != nil {
		return nil
	}
	out, err := d.Git(top, nil, "diff", "--name-only", "--no-renames", base, tree)
	if err != nil || out == "" {
		return nil
	}
	var paths []string
	for _, p := range strings.Split(out, "\n") {
		if !slices.ContainsFunc(others, func(t map[string]string) bool { _, ok := t[p]; return ok }) {
			paths = append(paths, p)
		}
	}
	return paths
}

func (d Direct) Work(in WorkIn) WorkOut {
	w := WorkOut{Files: []FileWork{}}
	if err := d.reachable(); err != nil {
		w.Err = "could not check: " + err.Error()
		return w
	}
	top, err := d.Git(in.Cwd, nil, "rev-parse", "--show-toplevel")
	if err != nil {
		w.Err = "not in a git repository"
		return w
	}
	w.Folder = top
	paths := map[string]bool{}
	for p := range in.Touched {
		paths[p] = true
	}
	for _, p := range in.Edited {
		if r := d.repoPath(top, in.Cwd, p); r != "" {
			paths[r] = true
		}
	}
	base, from := FirstCheckpoint(in.Checkpoints), d.changeBase(top, in.Checkpoints)
	if in.Worktree == "" && from != "" {
		for _, p := range d.shellEdits(top, from, in.Others) {
			paths[p] = true
		}
	}
	landed := in.Repo
	if landed == "" {
		landed = top
	}
	merged := true
	sorted := slices.Sorted(maps.Keys(paths))
	now, head := d.workBlobs(top, sorted), d.blobsAt(top, "HEAD", sorted)
	landedHead := head
	if landed != top {
		landedHead = d.blobsAt(landed, "HEAD", sorted)
	}
	var atFrom map[string]string
	if from != "" {
		atFrom = d.blobsAt(top, from, sorted)
	}
	for _, p := range sorted {
		mine, ok := in.Touched[p]
		if !ok {
			mine = now[p]
		}
		if from != "" && mine == atFrom[p] {
			continue
		}
		status := "changed_since"
		switch {
		case mine == head[p] || mine == landedHead[p] || d.committedSince(top, base, p, mine):
			status = "committed"
		case mine == now[p]:
			status = "uncommitted"
		}
		merged = merged && status != "uncommitted"
		w.Files = append(w.Files, FileWork{Path: p, Status: status})
	}
	if in.Worktree != "" {
		wt := Worktree{Cwd: in.Cwd, Repo: in.Repo, Worktree: in.Worktree, Branch: in.WorkBranch, Ignored: in.Ignored}
		left, err := d.Leftovers(wt)
		if err != nil {
			left = "changes Switchboard could not check"
		}
		w.Left = left
		merged = merged && left == ""
		w.Conflicts, _ = d.Conflicts(wt)
	}
	w.Merged = merged
	return w
}
