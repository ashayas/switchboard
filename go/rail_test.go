package main

import (
	"slices"
	"testing"
	"time"

	caution "github.com/nullentropy/caution"
)

func TestJAndKInTheSessionListReachTheDispatcherRow(t *testing.T) {
	d, one, two := &Agent{}, &Agent{}, &Agent{}
	name := map[*Agent]string{d: "dispatcher", one: "Ford", two: "Zaphod"}
	sessions := []*Agent{one, two}
	steps := []struct {
		from *Agent
		dir  int
		want *Agent
	}{
		{one, -1, d},
		{d, 1, one},
		{d, -1, two},
		{two, 1, d},
		{one, 1, two},
	}
	for _, st := range steps {
		if got := railStep(d, sessions, st.from, st.dir); got != st.want {
			t.Errorf("from %s by %d: got %s, want %s", name[st.from], st.dir, name[got], name[st.want])
		}
	}
	if got := railStep(d, sessions, &Agent{}, 1); got != nil {
		t.Errorf("from a session not in the list: got %s, want nothing", name[got])
	}
}

func railView(d *Agent, sessions ...*Agent) *View {
	v := &View{hub: &Hub{Dispatcher: d}, tiles: map[*Agent]*tile{}, body: caution.Panel()}
	v.buildWall()
	for _, a := range sessions {
		v.addTile(a)
	}
	v.buildShell()
	v.focus = &focusView{v: v, a: sessions[0]}
	return v
}

func TestRemovingTheOpenSessionOpensItsNeighbourInTheSessionList(t *testing.T) {
	d, one, two, three := &Agent{}, &Agent{}, &Agent{}, &Agent{}
	name := map[*Agent]string{d: "dispatcher", one: "Ford", two: "Zaphod", three: "Trillian"}
	cases := []struct {
		sessions []*Agent
		removed  *Agent
		want     *Agent
	}{
		{[]*Agent{one, two, three}, two, three},
		{[]*Agent{one, two, three}, three, two},
		{[]*Agent{one, two, three}, one, two},
		{[]*Agent{one}, one, d},
	}
	for _, c := range cases {
		if got := afterRemoval(d, c.sessions, c.removed); got != c.want {
			t.Errorf("removing %s: got %s, want %s", name[c.removed], name[got], name[c.want])
		}
	}
}

func TestRailOrder(t *testing.T) {
	now := time.Now()
	agents := make([]*Agent, 7)
	for i := range agents {
		agents[i] = &Agent{}
	}
	keys := map[*Agent]sessionKey{
		agents[0]: {group: "done", project: "a", finished: now.Add(-3 * time.Minute)},
		agents[1]: {group: "work", project: "b"},
		agents[2]: {group: "done", project: "b", finished: now.Add(-2 * time.Minute)},
		agents[3]: {group: "need", project: "b"},
		agents[4]: {group: "work", project: "a"},
		agents[5]: {group: "done", project: "a", finished: now.Add(-time.Minute)},
		agents[6]: {group: "wait", project: "b"},
	}
	key := func(a *Agent) sessionKey { return keys[a] }
	name := map[*Agent]int{}
	for i, a := range agents {
		name[a] = i
	}
	check := func(byProject bool, want ...int) {
		t.Helper()
		var got []int
		for _, a := range orderSessions(agents, key, byProject) {
			got = append(got, name[a])
		}
		if !slices.Equal(got, want) {
			t.Fatalf("byProject=%v: got %v, want %v", byProject, got, want)
		}
	}
	check(false, 3, 1, 4, 6, 5, 2, 0)
	check(true, 3, 1, 6, 4, 5, 0, 2)
}

func TestRailHeads(t *testing.T) {
	keys := []sessionKey{
		{group: "need", project: "magrathea"},
		{group: "work", project: "magrathea"},
		{group: "bg", project: "vogsphere"},
		{group: "done", project: "vogsphere"},
	}
	want := []railHead{{"Needs you", "magrathea"}, {"Working", "magrathea"}, {"", "vogsphere"}, {"Done", "vogsphere"}}
	if got := railHeads(keys, true); !slices.Equal(got, want) {
		t.Errorf("two projects: got %v, want %v", got, want)
	}
	want = []railHead{{"Needs you", ""}, {"Working", ""}, {"", ""}, {"Done", ""}}
	if got := railHeads(keys, false); !slices.Equal(got, want) {
		t.Errorf("one project: got %v, want %v", got, want)
	}
	one := []sessionKey{{group: "work", project: "magrathea"}, {group: "wait", project: "vogsphere"}}
	want = []railHead{{"", "magrathea"}, {"", "vogsphere"}}
	if got := railHeads(one, true); !slices.Equal(got, want) {
		t.Errorf("one section: got %v, want %v", got, want)
	}
}
