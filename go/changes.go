package main

import (
	"bufio"
	"bytes"
	"io"
	"slices"
	"strconv"
	"strings"
	"switchboard/host"
	"switchboard/repo"
	"sync"
	"time"
)

type diffLine struct {
	kind     byte
	old, new int
	text     string
}

type fileDiff struct {
	path, oldPath  string
	status         byte
	added, deleted int
	binary         bool
	tooLarge       bool
	more           int
	lines          []diffLine
	changed        []diffLine
}

type changes struct {
	on             string
	stale          bool
	files          []fileDiff
	top, base      string
	from, tree     string
	notes          []placedNote
	added, deleted int
	noGit          bool
	err            string
	took           time.Duration
}

type diffLimits struct {
	fileLines, totalLines, lineBytes int
}

var changeLimits = diffLimits{fileLines: 10000, totalLines: 100000, lineBytes: repo.LineBytes}

func firstCheckpoint(checkpoints []string) string { return repo.FirstCheckpoint(checkpoints) }

const patchCap = 32 << 20

func markCut(files []fileDiff, cut bool) {
	if cut && len(files) > 0 {
		files[len(files)-1].tooLarge = true
	}
}

func computeChanges(on, dir string, checkpoints []string, lim diffLimits) changes {
	var files []fileDiff
	var p repo.Patch
	var err error
	if d, ok := opsOn(on).(repo.Direct); ok && on == "" {
		p, err = d.ChangesStream(dir, checkpoints, func(r io.Reader) { files = parsePatch(r, lim) })
	} else {
		p, err = opsOn(on).Changes(dir, checkpoints, patchCap)
		if err == nil && p.From != "" {
			files = parsePatch(bytes.NewReader(p.Text), lim)
			markCut(files, p.Cut)
		}
	}
	switch {
	case p.NoGit:
		return changes{noGit: true}
	case err != nil:
		return changes{on: on, err: err.Error()}
	case p.From == "":
		return changes{on: on}
	}
	c := changes{on: on, files: files, top: p.Top, base: p.Base, from: p.From, tree: p.Tree, took: p.Took}
	for _, f := range files {
		c.added += f.added
		c.deleted += f.deleted
	}
	return c
}

func readCapped(br *bufio.Reader, max int) (string, bool, error) {
	var b []byte
	for {
		chunk, more, err := br.ReadLine()
		if err != nil {
			return string(b), len(b) > 0, err
		}
		if room := max - len(b); room > 0 {
			b = append(b, chunk[:min(room, len(chunk))]...)
		}
		if !more {
			return string(b), true, nil
		}
	}
}

func parsePatch(r io.Reader, lim diffLimits) []fileDiff {
	br := bufio.NewReaderSize(r, 64<<10)
	var files []fileDiff
	var f *fileDiff
	inHunk := false
	oldNo, newNo, kept := 0, 0, 0
	keep := func(l diffLine) {
		switch {
		case f.tooLarge:
		case len(f.lines) >= lim.fileLines:
			f.more++
		default:
			f.lines = append(f.lines, l)
			kept++
		}
	}
	for {
		line, ok, err := readCapped(br, lim.lineBytes+1)
		if !ok {
			break
		}
		if strings.HasPrefix(line, "diff --git ") {
			files = append(files, fileDiff{status: 'M'})
			f = &files[len(files)-1]
			f.path = headerPath(strings.TrimPrefix(line, "diff --git "))
			f.tooLarge = kept >= lim.totalLines
			inHunk = false
			continue
		}
		if f == nil {
			continue
		}
		if strings.HasPrefix(line, "@@") {
			inHunk = true
			oldNo, newNo = hunkStart(line)
			keep(diffLine{kind: '@', text: repo.ClipBytes(line, lim.lineBytes)})
			continue
		}
		if !inHunk {
			switch {
			case strings.HasPrefix(line, "new file mode"):
				f.status = 'A'
			case strings.HasPrefix(line, "deleted file mode"):
				f.status = 'D'
			case strings.HasPrefix(line, "rename from "):
				f.status, f.oldPath = 'R', unquotePath(strings.TrimPrefix(line, "rename from "))
			case strings.HasPrefix(line, "rename to "):
				f.path = unquotePath(strings.TrimPrefix(line, "rename to "))
			case strings.HasPrefix(line, "Binary files "), line == "GIT binary patch":
				f.binary = true
			case strings.HasPrefix(line, "+++ "):
				if p := patchPath(line[4:], "b/"); p != "" {
					f.path = p
				}
			case strings.HasPrefix(line, "--- "):
				if p := patchPath(line[4:], "a/"); p != "" && f.status == 'D' {
					f.path = p
				}
			}
			continue
		}
		if line == "" {
			line = " "
		}
		text := repo.ClipBytes(line[1:], lim.lineBytes)
		switch line[0] {
		case '+':
			f.added++
			keep(diffLine{kind: '+', new: newNo, text: text})
			newNo++
		case '-':
			f.deleted++
			keep(diffLine{kind: '-', old: oldNo, text: text})
			oldNo++
		case ' ':
			keep(diffLine{kind: ' ', old: oldNo, new: newNo, text: text})
			oldNo++
			newNo++
		case '\\':
			keep(diffLine{kind: '\\', text: text})
		}
		if err != nil {
			break
		}
	}
	for i := range files {
		if files[i].tooLarge || files[i].binary {
			files[i].lines, files[i].more = nil, 0
		}
	}
	return files
}

func hunkStart(line string) (int, int) {
	f := strings.Fields(line)
	if len(f) < 3 {
		return 0, 0
	}
	num := func(s string) int {
		s, _, _ = strings.Cut(s[1:], ",")
		n, _ := strconv.Atoi(s)
		return n
	}
	return num(f[1]), num(f[2])
}

func unquotePath(s string) string {
	if strings.HasPrefix(s, `"`) {
		if u, err := strconv.Unquote(s); err == nil {
			return u
		}
	}
	return s
}

func patchPath(s, prefix string) string {
	s = unquotePath(strings.TrimSuffix(s, "\t"))
	if s == "/dev/null" {
		return ""
	}
	return strings.TrimPrefix(s, prefix)
}

func headerPath(rest string) string {
	if strings.HasPrefix(rest, `"`) {
		if i := strings.Index(rest, `" `); i > 0 {
			return patchPath(rest[i+2:], "b/")
		}
	}
	if n := len(rest) - 5; n > 0 && n%2 == 0 && strings.HasPrefix(rest, "a/") {
		return rest[len(rest)-n/2:]
	}
	if i := strings.LastIndex(rest, " b/"); i >= 0 {
		return rest[i+3:]
	}
	return rest
}

type changeState struct {
	c       changes
	base    string
	have    bool
	running bool
	again   bool
}

var (
	changeMu     sync.Mutex
	changeStore  = map[*Agent]*changeState{}
	changeTimers = map[*Agent]*time.Timer{}
	changeSlots  = make(chan struct{}, 2)
)

const changeDelay = 400 * time.Millisecond

func (h *Hub) changesSoon(a *Agent) {
	if h == nil || a == nil || a == h.Dispatcher {
		return
	}
	changeMu.Lock()
	defer changeMu.Unlock()
	if changeTimers[a] != nil {
		return
	}
	changeTimers[a] = time.AfterFunc(changeDelay, func() {
		changeMu.Lock()
		delete(changeTimers, a)
		changeMu.Unlock()
		h.refreshChanges(a)
	})
}

func sessionBase(a *Agent) string {
	a.mu.Lock()
	defer a.mu.Unlock()
	return firstCheckpoint(a.Meta.Checkpoints)
}

func (h *Hub) changesOf(a *Agent) (changes, bool) {
	a.mu.Lock()
	base, notes := firstCheckpoint(a.Meta.Checkpoints), a.Meta.Notes
	a.mu.Unlock()
	changeMu.Lock()
	st := changeStore[a]
	if st == nil || !st.have || st.base != base {
		changeMu.Unlock()
		return changes{}, false
	}
	c := st.c
	changeMu.Unlock()
	c.notes = slices.DeleteFunc(slices.Clone(c.notes), func(p placedNote) bool {
		return !slices.ContainsFunc(notes, func(n Note) bool { return n.ID == p.ID })
	})
	return c, true
}

func (h *Hub) ensureChanges(a *Agent) {
	base := sessionBase(a)
	changeMu.Lock()
	st := changeStore[a]
	known := st != nil && (st.have && st.base == base || st.running)
	changeMu.Unlock()
	if !known {
		h.refreshChanges(a)
	}
}

func (h *Hub) refreshChanges(a *Agent) {
	if h == nil || a == nil || a == h.Dispatcher {
		return
	}
	changeMu.Lock()
	st := changeStore[a]
	if st == nil {
		st = &changeState{}
		changeStore[a] = st
	}
	if st.running {
		st.again = true
		changeMu.Unlock()
		return
	}
	st.running = true
	changeMu.Unlock()
	go func() {
		for {
			c := h.computeFor(a)
			changeMu.Lock()
			st.c, st.have, st.base = c, true, c.base
			again := st.again
			st.again, st.running = false, again
			changeMu.Unlock()
			h.each(func(v *View) { v.s.Update(func() { v.changesReady(a) }) })
			if !again {
				return
			}
		}
	}()
}

func (h *Hub) computeFor(a *Agent) changes {
	a.mu.Lock()
	on, dir, cps, notes := a.Meta.Host, a.Meta.Cwd, slices.Clone(a.Meta.Checkpoints), a.Meta.Notes
	a.mu.Unlock()
	if on != "" && hostState(on) != host.Connected {
		changeMu.Lock()
		st := changeStore[a]
		changeMu.Unlock()
		if st != nil && st.have && st.c.err == "" && !st.c.noGit {
			c := st.c
			c.stale = true
			return c
		}
	}
	changeSlots <- struct{}{}
	c := computeChanges(on, dir, cps, changeLimits)
	<-changeSlots
	c.base = firstCheckpoint(cps)
	c = h.settleNotes(a, notes, c)
	h.settleTalks(a, c)
	return c
}

func (h *Hub) forgetChanges(a *Agent) {
	changeMu.Lock()
	if t := changeTimers[a]; t != nil {
		t.Stop()
		delete(changeTimers, a)
	}
	delete(changeStore, a)
	changeMu.Unlock()
}
