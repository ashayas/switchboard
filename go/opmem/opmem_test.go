package opmem

import (
	"strings"
	"testing"
	"time"
)

func TestRepoKey(t *testing.T) {
	for _, c := range []struct{ origin, host, path, want string }{
		{"git@github.com:Magrathea/Earth.git", "", "/src/earth", "github.com/Magrathea/Earth"},
		{"https://GitHub.com/Magrathea/Earth", "box", "/home/ford/earth", "github.com/Magrathea/Earth"},
		{"ssh://git@github.com/Magrathea/Earth.git", "", "", "github.com/Magrathea/Earth"},
		{"", "", "/src/earth", "local:/src/earth"},
		{"", "box", "/home/ford/earth", "box:/home/ford/earth"},
		{"", "", "", ""},
	} {
		if got := RepoKey(c.origin, c.host, c.path); got != c.want {
			t.Errorf("RepoKey(%q, %q, %q) = %q, want %q", c.origin, c.host, c.path, got, c.want)
		}
	}
}

func TestMemoryBudget(t *testing.T) {
	day := func(d int) time.Time { return time.Date(2026, 1, d, 0, 0, 0, 0, time.UTC) }
	es := []Entry{
		{ID: "old", Scope: General, Updated: day(1), Body: strings.Repeat("a", 40)},
		{ID: "new", Scope: General, Updated: day(5), Body: strings.Repeat("b", 40)},
		{ID: "mine", Scope: Repo, Repo: "r", Updated: day(2), Body: strings.Repeat("c", 40)},
		{ID: "other", Scope: Repo, Repo: "x", Updated: day(9), Body: "d"},
		{ID: "small", Scope: General, Updated: day(0), Body: "e"},
	}
	var ids []string
	for _, e := range ForPrompt(es, "r", 90) {
		ids = append(ids, e.ID)
	}
	if got := strings.Join(ids, ","); got != "mine,new,small" {
		t.Fatalf("picked %s, want mine,new,small", got)
	}
}

func TestMemoryEntry(t *testing.T) {
	s := Open(t.TempDir())
	e, err := s.Put(Entry{Repo: "github.com/magrathea/earth", Session: "s1", Body: "  run make check first  "})
	if err != nil {
		t.Fatal(err)
	}
	if err := s.Recalled([]string{e.ID}); err != nil {
		t.Fatal(err)
	}
	got, err := s.Get(e.ID)
	if err != nil || got.Scope != Repo || got.Repo != "github.com/magrathea/earth" || got.Session != "s1" || got.Recalls != 1 || got.Body != "run make check first" {
		t.Fatalf("got %+v, %v", got, err)
	}
	if _, err := s.Get("../x"); err == nil {
		t.Fatal("read outside the store")
	}
}

func TestRunLog(t *testing.T) {
	s := Open(t.TempDir())
	for _, id := range []string{"a", "b", "a"} {
		if err := s.AddRun(Run{Session: id, Title: id}); err != nil {
			t.Fatal(err)
		}
	}
	cost := 1.5
	if err := s.UpdateRun("a", func(r *Run) { r.Outcome, r.Cost = "done", &cost }); err != nil {
		t.Fatal(err)
	}
	runs, _ := s.Runs()
	if len(runs) != 3 || runs[0].Outcome != "" || runs[2].Outcome != "done" || *runs[2].Cost != 1.5 {
		t.Fatalf("runs %+v", runs)
	}
}

func TestMemorySearch(t *testing.T) {
	day := func(d int) time.Time { return time.Date(2026, 1, d, 0, 0, 0, 0, time.UTC) }
	es := []Entry{
		{ID: "a", Scope: General, Updated: day(1), Body: "The user wants tests run one at a time"},
		{ID: "b", Scope: Repo, Repo: "github.com/magrathea/earth", Updated: day(2), Body: "Run go test with -race"},
		{ID: "c", Scope: General, Updated: day(3), Body: "Prefers short commit messages"},
		{ID: "d", Scope: Repo, Repo: "github.com/magrathea/krikkit", Updated: day(4), Body: "Tests need a database"},
	}
	ids := func(out []Entry) string {
		var s []string
		for _, e := range out {
			s = append(s, e.ID)
		}
		return strings.Join(s, ",")
	}
	for _, c := range []struct {
		query string
		limit int
		want  string
	}{
		{"tests run", 0, "a,d,b"},
		{"TEST, earth!", 0, "b,d,a"},
		{"magrathea", 1, "d"},
		{"nothing", 0, ""},
		{"", 0, "d,c,b,a"},
	} {
		if got := ids(Search(es, c.query, c.limit)); got != c.want {
			t.Errorf("Search(%q, %d) = %s, want %s", c.query, c.limit, got, c.want)
		}
	}
}
