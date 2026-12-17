package repo

import (
	"context"
	"fmt"
	"maps"
	"slices"
	"strconv"
	"strings"
	"unicode"

	"switchboard/host"
)

const LineBytes = 2000

func ClipBytes(s string, n int) string {
	if len(s) < n {
		return s
	}
	cut := n
	for cut > 0 && cut < len(s) && s[cut]&0xc0 == 0x80 {
		cut--
	}
	return s[:cut] + "…"
}

type Lines struct {
	Added   map[string]bool `json:"added,omitempty"`
	Removed map[string]bool `json:"removed,omitempty"`
}

type Claims struct {
	Name  string            `json:"name"`
	Files map[string]*Lines `json:"files"`
}

func (c *Claims) Add(path string, kind byte, text string) {
	if c.Files == nil {
		c.Files = map[string]*Lines{}
	}
	l := c.Files[path]
	if l == nil {
		l = &Lines{Added: map[string]bool{}, Removed: map[string]bool{}}
		c.Files[path] = l
	}
	switch kind {
	case '+':
		l.Added[text] = true
	case '-':
		l.Removed[text] = true
	}
}

type Hunk struct {
	Head  string
	Lines []string
}

func (h Hunk) At() int {
	f := strings.Fields(h.Head)
	if len(f) < 3 {
		return 0
	}
	s, _, _ := strings.Cut(f[2][1:], ",")
	n, _ := strconv.Atoi(s)
	return n
}

type Verdict int

const (
	NotMine Verdict = iota
	Mine
	Unsure
)

func trivial(s string) bool {
	return !strings.ContainsFunc(s, func(r rune) bool { return unicode.IsLetter(r) || unicode.IsDigit(r) })
}

func claims(l *Lines, line string) bool {
	if l == nil {
		return false
	}
	text := ClipBytes(line[1:], LineBytes)
	if line[0] == '+' {
		return l.Added[text]
	}
	return l.Removed[text]
}

func Attribute(h Hunk, me *Lines, others map[string]*Lines) (Verdict, string) {
	tally := func(skipTrivial bool) (mine, shared, unknown int, theirs []string) {
		for _, line := range h.Lines {
			if line == "" || line[0] != '+' && line[0] != '-' || skipTrivial && trivial(line[1:]) {
				continue
			}
			var who []string
			for _, name := range slices.Sorted(maps.Keys(others)) {
				if claims(others[name], line) {
					who = append(who, name)
				}
			}
			switch me := claims(me, line); {
			case me && len(who) == 0:
				mine++
			case me:
				shared++
			case len(who) > 0:
				theirs = append(theirs, who...)
			default:
				unknown++
			}
		}
		return
	}
	mine, shared, unknown, theirs := tally(true)
	if mine+shared+unknown+len(theirs) == 0 {
		mine, shared, unknown, theirs = tally(false)
	}
	switch {
	case mine == 0 && shared == 0:
		return NotMine, ""
	case len(theirs) > 0:
		return Unsure, theirs[0]
	case mine == 0:
		return Unsure, "another session"
	case unknown > 0:
		return Unsure, "an edit no session made through its edit tools"
	}
	return Mine, ""
}

type fileHunks struct {
	path   string
	header []string
	hunks  []Hunk
	binary bool
}

func parseZeroDiff(text string) []fileHunks {
	var files []fileHunks
	var f *fileHunks
	for _, line := range strings.Split(strings.TrimSuffix(text, "\n"), "\n") {
		switch {
		case strings.HasPrefix(line, "diff --git "):
			files = append(files, fileHunks{header: []string{line}})
			f = &files[len(files)-1]
		case f == nil:
		case strings.HasPrefix(line, "@@"):
			f.hunks = append(f.hunks, Hunk{Head: line})
		case len(f.hunks) > 0:
			h := &f.hunks[len(f.hunks)-1]
			h.Lines = append(h.Lines, line)
		case strings.HasPrefix(line, "old mode "), strings.HasPrefix(line, "new mode "):
		default:
			if strings.HasPrefix(line, "Binary files ") {
				f.binary = true
			}
			if p, ok := strings.CutPrefix(line, "+++ "); ok && p != "/dev/null" {
				f.path = strings.TrimPrefix(unquote(strings.TrimSuffix(p, "\t")), "b/")
			}
			if p, ok := strings.CutPrefix(line, "--- "); ok && f.path == "" && p != "/dev/null" {
				f.path = strings.TrimPrefix(unquote(strings.TrimSuffix(p, "\t")), "a/")
			}
			f.header = append(f.header, line)
		}
	}
	return files
}

func unquote(s string) string {
	if u, err := strconv.Unquote(s); err == nil {
		return u
	}
	return s
}

type StageOut struct {
	Files     int  `json:"files"`
	Hunks     int  `json:"hunks"`
	Edited    bool `json:"edited,omitempty"`
	Staged    int  `json:"staged,omitempty"`
	Committed bool `json:"committed,omitempty"`
}

func (d Direct) Snapshot(cwd string) (string, string, error) {
	top, err := d.Git(cwd, nil, "rev-parse", "--show-toplevel")
	if err != nil {
		return "", "", fmt.Errorf("not in a git repository")
	}
	tree, err := d.snapshotTree(top)
	return top, tree, err
}

func (d Direct) LinesBetween(top, from, to string) (map[string]*Lines, error) {
	diff, err := d.raw(top, "-c", "core.quotePath=false", "diff", "-U0", "--no-color", "--no-ext-diff", "--no-renames",
		"--src-prefix=a/", "--dst-prefix=b/", from, to)
	if err != nil {
		return nil, err
	}
	var c Claims
	for _, f := range parseZeroDiff(diff) {
		if f.binary || f.path == "" {
			continue
		}
		c.Add(f.path, 0, "")
		for _, h := range f.hunks {
			for _, line := range h.Lines {
				if line != "" && (line[0] == '+' || line[0] == '-') {
					c.Add(f.path, line[0], ClipBytes(line[1:], LineBytes))
				}
			}
		}
	}
	return c.Files, nil
}

func (d Direct) settled(top string, paths []string, mine map[string]*Lines, theirs map[string]map[string]*Lines) (int, bool) {
	staged := 0
	diff, err := d.raw(top, append([]string{"-c", "core.quotePath=false", "diff", "--cached", "-U0", "--no-color", "--no-ext-diff", "--no-renames",
		"--src-prefix=a/", "--dst-prefix=b/", "--"}, paths...)...)
	if err == nil {
		for _, f := range parseZeroDiff(diff) {
			for _, h := range f.hunks {
				if v, _ := Attribute(h, mine[f.path], theirs[f.path]); v != NotMine {
					staged++
				}
			}
		}
	}
	committed := false
	for _, p := range paths {
		r, err := d.run(top, nil, 0, "show", "HEAD:"+p)
		if err != nil || r.Cut {
			continue
		}
		head := map[string]bool{}
		if r.Code == 0 {
			for _, line := range strings.Split(string(r.Out), "\n") {
				head[ClipBytes(line, LineBytes)] = true
			}
		}
		for text := range mine[p].Added {
			committed = committed || !trivial(text) && head[text]
		}
		for text := range mine[p].Removed {
			committed = committed || !trivial(text) && !head[text]
		}
	}
	return staged, committed
}

type StageError struct{ Spots []string }

func (e StageError) Error() string {
	more := ""
	if len(e.Spots) > 3 {
		more = fmt.Sprintf(" and %d more", len(e.Spots)-3)
	}
	return "Nothing was staged. Switchboard cannot tell whose change this is in " + strings.Join(e.Spots[:min(3, len(e.Spots))], "; ") + more + ". Stage those files by hand."
}

func (d Direct) resolve(top, cwd string, c Claims) map[string]*Lines {
	out := map[string]*Lines{}
	for p, l := range c.Files {
		r := d.repoPath(top, cwd, p)
		if r == "" {
			continue
		}
		if have := out[r]; have != nil {
			maps.Copy(have.Added, l.Added)
			maps.Copy(have.Removed, l.Removed)
			continue
		}
		out[r] = &Lines{Added: maps.Clone(l.Added), Removed: maps.Clone(l.Removed)}
	}
	return out
}

func (d Direct) StageSession(cwd string, me Claims, others []Claims) (StageOut, error) {
	var out StageOut
	if err := d.reachable(); err != nil {
		return out, err
	}
	top, err := d.Git(cwd, nil, "rev-parse", "--show-toplevel")
	if err != nil {
		return out, fmt.Errorf("not in a git repository")
	}
	mine := d.resolve(top, cwd, me)
	if len(mine) == 0 {
		return out, nil
	}
	out.Edited = true
	theirs := map[string]map[string]*Lines{}
	for _, o := range others {
		for p, l := range d.resolve(top, cwd, o) {
			if theirs[p] == nil {
				theirs[p] = map[string]*Lines{}
			}
			theirs[p][o.Name] = l
		}
	}
	paths := slices.Sorted(maps.Keys(mine))
	diff, err := d.raw(top, append([]string{"-c", "core.quotePath=false", "diff", "-U0", "--no-color", "--no-ext-diff", "--no-renames",
		"--src-prefix=a/", "--dst-prefix=b/", "--"}, paths...)...)
	if err != nil {
		return out, err
	}
	files := parseZeroDiff(diff)
	if untracked, err := d.Git(top, nil, append([]string{"-c", "core.quotePath=false", "ls-files", "--others", "--exclude-standard", "--"}, paths...)...); err == nil && untracked != "" {
		for _, p := range strings.Split(untracked, "\n") {
			r, err := d.run(top, nil, 0, "diff", "--no-index", "-U0", "--no-color", "--no-ext-diff", "--src-prefix=a/", "--dst-prefix=b/", "--", "/dev/null", p)
			if err != nil || r.Code > 1 {
				return out, fmt.Errorf("could not read %s", p)
			}
			nf := parseZeroDiff(string(r.Out))
			for i := range nf {
				nf[i].path, nf[i].header = p, nil
			}
			files = append(files, nf...)
		}
	}
	var patch strings.Builder
	var adds, spots []string
	for _, f := range files {
		if f.binary || mine[f.path] == nil {
			continue
		}
		var picked []Hunk
		for _, h := range f.hunks {
			switch v, who := Attribute(h, mine[f.path], theirs[f.path]); v {
			case Mine:
				picked = append(picked, h)
			case Unsure:
				spots = append(spots, fmt.Sprintf("%s near line %d, which %s also changed", f.path, h.At(), who))
			}
		}
		if len(picked) == 0 {
			continue
		}
		if f.header == nil {
			if len(picked) == len(f.hunks) {
				adds = append(adds, f.path)
				out.Files++
				out.Hunks += len(picked)
			}
			continue
		}
		out.Files++
		out.Hunks += len(picked)
		patch.WriteString(strings.Join(f.header, "\n") + "\n")
		for _, h := range picked {
			patch.WriteString(h.Head + "\n" + strings.Join(h.Lines, "\n") + "\n")
		}
	}
	if len(spots) > 0 {
		return StageOut{}, StageError{Spots: spots}
	}
	if out.Hunks == 0 {
		out.Staged, out.Committed = d.settled(top, paths, mine, theirs)
		return out, nil
	}
	if patch.Len() > 0 {
		r, err := d.H.Run(context.Background(), host.Cmd{Argv: []string{"git", "-C", top, "apply", "--cached", "--unidiff-zero", "--whitespace=nowarn", "-"}, Stdin: []byte(patch.String())})
		if err != nil {
			return StageOut{}, fmt.Errorf("git apply: %w", err)
		}
		if r.Code != 0 {
			return StageOut{}, fmt.Errorf("git apply: %s", strings.TrimSpace(string(r.Err)))
		}
	}
	if len(adds) > 0 {
		if _, err := d.Git(top, nil, append([]string{"add", "--"}, adds...)...); err != nil {
			return out, err
		}
	}
	return out, nil
}
