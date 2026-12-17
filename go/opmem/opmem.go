package opmem

import (
	"bufio"
	"bytes"
	"cmp"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"
)

const (
	PromptBudget = 16 << 10
	Cap          = 64 << 10
)

const (
	General = "general"
	Repo    = "repo"
)

var mu sync.Mutex

type Entry struct {
	ID      string
	Scope   string
	Repo    string
	Created time.Time
	Updated time.Time
	Session string
	Recalls int
	Body    string
}

func (e Entry) Size() int { return len(e.Body) }

type Run struct {
	Date    time.Time `json:"date"`
	Session string    `json:"session"`
	Title   string    `json:"title,omitempty"`
	Repo    string    `json:"repo,omitempty"`
	Goal    string    `json:"goal,omitempty"`
	Host    string    `json:"host,omitempty"`
	Outcome string    `json:"outcome,omitempty"`
	Cost    *float64  `json:"cost,omitempty"`
}

func (r Run) Line() string {
	var b strings.Builder
	b.WriteString(r.Date.Local().Format("2006-01-02") + " " + r.Title)
	if r.Repo != "" {
		b.WriteString(" in " + r.Repo)
	}
	if r.Goal != "" {
		b.WriteString(", goal " + r.Goal)
	}
	if r.Host != "" {
		b.WriteString(", on " + r.Host)
	}
	b.WriteString(": " + cmp.Or(r.Outcome, "no outcome recorded"))
	if r.Cost != nil {
		fmt.Fprintf(&b, ", $%.2f", *r.Cost)
	}
	return b.String()
}

type Store struct{ dir string }

func Open(dir string) Store { return Store{dir: dir} }

func (s Store) memDir() string { return filepath.Join(s.dir, "memory") }

func (s Store) runsPath() string { return filepath.Join(s.dir, "runs.jsonl") }

var validID = regexp.MustCompile(`^[a-z0-9-]{1,64}$`)

func (s Store) entryPath(id string) (string, error) {
	if !validID.MatchString(id) {
		return "", fmt.Errorf("no memory entry %q", id)
	}
	return filepath.Join(s.memDir(), id+".md"), nil
}

func (s Store) Entries() ([]Entry, error) {
	names, err := os.ReadDir(s.memDir())
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var out []Entry
	for _, n := range names {
		id, ok := strings.CutSuffix(n.Name(), ".md")
		if !ok || !validID.MatchString(id) {
			continue
		}
		e, err := s.Get(id)
		if err != nil {
			continue
		}
		out = append(out, e)
	}
	slices.SortFunc(out, func(a, b Entry) int { return a.Created.Compare(b.Created) })
	return out, nil
}

func (s Store) Get(id string) (Entry, error) {
	p, err := s.entryPath(id)
	if err != nil {
		return Entry{}, err
	}
	b, err := os.ReadFile(p)
	if errors.Is(err, os.ErrNotExist) {
		return Entry{}, fmt.Errorf("no memory entry %q", id)
	}
	if err != nil {
		return Entry{}, err
	}
	e := parseEntry(b)
	e.ID = id
	return e, nil
}

func (s Store) Put(e Entry) (Entry, error) {
	mu.Lock()
	defer mu.Unlock()
	return s.put(e)
}

func (s Store) put(e Entry) (Entry, error) {
	e.Body = strings.TrimSpace(e.Body)
	if e.Body == "" {
		return Entry{}, errors.New("a memory entry needs text")
	}
	switch {
	case e.Scope == "" && e.Repo == "", e.Scope == General:
		e.Scope, e.Repo = General, ""
	case e.Scope == "" || e.Scope == Repo:
		if e.Repo == "" {
			return Entry{}, errors.New("a repo entry needs a repo")
		}
		e.Scope = Repo
	default:
		return Entry{}, fmt.Errorf("unknown scope %q; use general or repo", e.Scope)
	}
	now := time.Now().UTC()
	if e.ID == "" {
		e.ID, e.Created = newEntryID(), now
	} else if old, err := s.Get(e.ID); err == nil {
		e.Created = old.Created
	} else {
		return Entry{}, err
	}
	e.Updated = now
	p, err := s.entryPath(e.ID)
	if err != nil {
		return Entry{}, err
	}
	if err := writeFile(p, formatEntry(e)); err != nil {
		return Entry{}, err
	}
	changes.Add(1)
	return e, nil
}

func (s Store) Delete(id string) error {
	mu.Lock()
	defer mu.Unlock()
	p, err := s.entryPath(id)
	if err != nil {
		return err
	}
	err = os.Remove(p)
	if errors.Is(err, os.ErrNotExist) {
		return fmt.Errorf("no memory entry %q", id)
	}
	changes.Add(1)
	return err
}

func (s Store) Recalled(ids []string) error {
	mu.Lock()
	defer mu.Unlock()
	for _, id := range ids {
		e, err := s.Get(id)
		if err != nil {
			continue
		}
		e.Recalls++
		p, _ := s.entryPath(id)
		if err := writeFile(p, formatEntry(e)); err != nil {
			return err
		}
	}
	return nil
}

func (s Store) Size() (int, error) {
	es, err := s.Entries()
	n := 0
	for _, e := range es {
		n += e.Size()
	}
	return n, err
}

func (s Store) RemoveAll() error {
	mu.Lock()
	defer mu.Unlock()
	changes.Add(1)
	return os.RemoveAll(s.dir)
}

var changes atomic.Int64

func Changes() int64 { return changes.Load() }

func ForPrompt(entries []Entry, repo string, budget int) []Entry {
	var picked []Entry
	for _, e := range entries {
		if e.Scope == General || repo != "" && e.Repo == repo {
			picked = append(picked, e)
		}
	}
	slices.SortStableFunc(picked, func(a, b Entry) int {
		if (a.Scope == Repo) != (b.Scope == Repo) {
			if a.Scope == Repo {
				return -1
			}
			return 1
		}
		return b.Updated.Compare(a.Updated)
	})
	out := picked[:0]
	used := 0
	for _, e := range picked {
		if used+e.Size() > budget {
			continue
		}
		used += e.Size()
		out = append(out, e)
	}
	return out
}

func (s Store) AddRun(r Run) error {
	mu.Lock()
	defer mu.Unlock()
	if r.Date.IsZero() {
		r.Date = time.Now().UTC()
	}
	b, err := json.Marshal(r)
	if err != nil {
		return err
	}
	if err := os.MkdirAll(s.dir, 0o700); err != nil {
		return err
	}
	f, err := os.OpenFile(s.runsPath(), os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o600)
	if err != nil {
		return err
	}
	_, err = f.Write(append(b, '\n'))
	if cerr := f.Close(); err == nil {
		err = cerr
	}
	return err
}

func (s Store) Runs() ([]Run, error) {
	b, err := os.ReadFile(s.runsPath())
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var out []Run
	sc := bufio.NewScanner(bytes.NewReader(b))
	sc.Buffer(nil, 1<<20)
	for sc.Scan() {
		var r Run
		if json.Unmarshal(sc.Bytes(), &r) == nil {
			out = append(out, r)
		}
	}
	return out, sc.Err()
}

func (s Store) UpdateRun(session string, fn func(*Run)) error {
	mu.Lock()
	defer mu.Unlock()
	runs, err := s.Runs()
	if err != nil {
		return err
	}
	i := len(runs) - 1
	for i >= 0 && runs[i].Session != session {
		i--
	}
	if i < 0 {
		return fmt.Errorf("no run for session %s", session)
	}
	fn(&runs[i])
	var b bytes.Buffer
	for _, r := range runs {
		line, _ := json.Marshal(r)
		b.Write(append(line, '\n'))
	}
	return writeFile(s.runsPath(), b.Bytes())
}

func RepoKey(origin, host, path string) string {
	if k := RemoteKey(origin); k != "" {
		return k
	}
	if path == "" {
		return ""
	}
	return cmp.Or(host, "local") + ":" + path
}

func RemoteKey(raw string) string {
	s := strings.TrimSpace(raw)
	if u, err := url.Parse(s); err == nil && u.Scheme != "" && u.Host != "" {
		s = strings.ToLower(u.Hostname()) + "/" + strings.Trim(u.Path, "/")
	} else if at := strings.Index(s, "@"); at >= 0 && strings.Contains(s[at:], ":") {
		hostPart, path, _ := strings.Cut(s[at+1:], ":")
		s = strings.ToLower(hostPart) + "/" + strings.Trim(path, "/")
	}
	return strings.TrimSuffix(s, ".git")
}

func newEntryID() string {
	var b [6]byte
	_, _ = rand.Read(b[:])
	return hex.EncodeToString(b[:])
}

func formatEntry(e Entry) []byte {
	var b bytes.Buffer
	b.WriteString("---\n")
	fmt.Fprintf(&b, "scope: %s\n", e.Scope)
	if e.Repo != "" {
		fmt.Fprintf(&b, "repo: %s\n", e.Repo)
	}
	fmt.Fprintf(&b, "created: %s\n", e.Created.UTC().Format(time.RFC3339))
	fmt.Fprintf(&b, "updated: %s\n", e.Updated.UTC().Format(time.RFC3339))
	if e.Session != "" {
		fmt.Fprintf(&b, "session: %s\n", e.Session)
	}
	fmt.Fprintf(&b, "recalls: %d\n", e.Recalls)
	b.WriteString("---\n")
	b.WriteString(e.Body + "\n")
	return b.Bytes()
}

func parseEntry(b []byte) Entry {
	var e Entry
	rest, ok := bytes.CutPrefix(b, []byte("---\n"))
	if !ok {
		e.Scope, e.Body = General, strings.TrimSpace(string(b))
		return e
	}
	head, body, _ := bytes.Cut(rest, []byte("\n---\n"))
	for line := range strings.SplitSeq(string(head), "\n") {
		k, v, _ := strings.Cut(line, ":")
		v = strings.TrimSpace(v)
		switch strings.TrimSpace(k) {
		case "scope":
			e.Scope = v
		case "repo":
			e.Repo = v
		case "created":
			e.Created, _ = time.Parse(time.RFC3339, v)
		case "updated":
			e.Updated, _ = time.Parse(time.RFC3339, v)
		case "session":
			e.Session = v
		case "recalls":
			e.Recalls, _ = strconv.Atoi(v)
		}
	}
	if e.Scope != Repo {
		e.Scope, e.Repo = General, ""
	}
	e.Body = strings.TrimSpace(string(body))
	return e
}

func writeFile(p string, b []byte) error {
	if err := os.MkdirAll(filepath.Dir(p), 0o700); err != nil {
		return err
	}
	tmp := p + ".tmp"
	if err := os.WriteFile(tmp, b, 0o600); err != nil {
		return err
	}
	return os.Rename(tmp, p)
}
