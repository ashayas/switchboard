package main

import (
	"fmt"
	"slices"
	"strings"
	"testing"

	caution "github.com/nullentropy/caution"
	"github.com/nullentropy/caution/wire"
)

func windowView(t *testing.T, open *Agent, sessions ...*Agent) *View {
	t.Helper()
	if len(sessions) == 0 {
		sessions = []*Agent{{}}
	}
	d := open
	if slices.Contains(sessions, open) {
		d = &Agent{}
	}
	v := railView(d, sessions...)
	v.focus = nil
	v.header, v.statsRow, v.compact, v.headBrand = caution.Panel(), caution.Panel(), caution.Panel(), caution.HStack()
	v.layoutWall()
	v.openFocus(open)
	return v
}

func builtCount(f *focusView) int {
	n := 0
	for i := range f.shown {
		if f.shown[i].built() {
			n++
		}
	}
	return n
}

func askTexts(n *caution.Node) []string {
	var out []string
	if n.Type() == wire.RichText {
		if spans, ok := n.Prop("spans").([]caution.Span); ok && len(spans) == 1 && strings.HasPrefix(spans[0].Text, "How are") {
			out = append(out, spans[0].Text)
		}
	}
	for _, k := range n.Children() {
		out = append(out, askTexts(k)...)
	}
	return out
}

func earlierLabel(f *focusView) string {
	var find func(n *caution.Node) string
	find = func(n *caution.Node) string {
		if s, ok := n.Prop("label").(string); ok && strings.HasPrefix(s, "Show ") {
			return s
		}
		for _, k := range n.Children() {
			if s := find(k); s != "" {
				return s
			}
		}
		return ""
	}
	return find(f.more)
}

func TestALongConversationOpensWithOnlyItsNewestEntries(t *testing.T) {
	d := &Agent{Entries: longConversation(2000)}
	f := windowView(t, d).focus
	if got := builtCount(f); got > openWindow+10 {
		t.Fatalf("opening built %d of 2000 entries, want about %d", got, openWindow)
	}
	if len(f.shown) != 2000 {
		t.Fatalf("the conversation tracks %d entries, want 2000", len(f.shown))
	}
	if !f.shown[1999].built() || f.shown[f.from-1].built() || !f.shown[f.from].built() {
		t.Fatalf("the built entries are not the newest ones (from %d)", f.from)
	}
	if want := fmt.Sprintf("Show %d earlier", f.from-f.earlier[0].lo); earlierLabel(f) != want {
		t.Errorf("the top row reads %q, want %q", earlierLabel(f), want)
	}
}

func TestTheOpeningWindowNeverSplitsARunOfToolSteps(t *testing.T) {
	es := longConversation(2000)
	for _, want := range []int{1999, 1500, 37} {
		got := runStart(es, want)
		if got > want || (got > 0 && es[got].Kind == EntryTool && es[got-1].Kind == EntryTool) {
			t.Errorf("a window starting near %d starts at %d, inside a run of tool steps", want, got)
		}
	}
}

func TestShowEarlierAddsOlderEntriesAboveInOrderUntilAllAreShown(t *testing.T) {
	d := &Agent{Entries: longConversation(2000)}
	f := windowView(t, d).focus
	var want []string
	for _, e := range d.Entries {
		if e.Kind == EntryUser {
			want = append(want, e.Text)
		}
	}
	for range 20 {
		if f.from == 0 {
			break
		}
		f.showEarlier()
		if got := askTexts(f.feed); !slices.Equal(got, want[len(want)-len(got):]) {
			t.Fatalf("after showing earlier entries the messages are out of order: first %q", got[0])
		}
	}
	if f.from != 0 || builtCount(f) != 2000 {
		t.Fatalf("after showing everything, %d of 2000 entries are built", builtCount(f))
	}
	if got := askTexts(f.feed); !slices.Equal(got, want) {
		t.Fatalf("the whole conversation shows %d messages, want %d in order", len(got), len(want))
	}
	if earlierLabel(f) != "" {
		t.Error("the Show earlier row is still there with nothing left to show")
	}
}

func TestEntriesArrivingWhileOpenAreAddedAtTheBottom(t *testing.T) {
	d := &Agent{Entries: longConversation(2000)}
	f := windowView(t, d).focus
	built := builtCount(f)
	d.Entries = append(d.Entries, Entry{Kind: EntryUser, Text: "How are we now?"})
	f.update(d.Snapshot())
	if builtCount(f) != built+1 || !f.shown[2000].built() {
		t.Fatal("a new entry was not added")
	}
	kids := f.list.Children()
	if got := askTexts(kids[len(kids)-1]); !slices.Equal(got, []string{"How are we now?"}) {
		t.Fatalf("the newest row shows %q, want the new message", got)
	}
}

func TestRestoreUsesTheMessagesPlaceInTheWholeConversation(t *testing.T) {
	s := &Agent{Entries: longConversation(2000)}
	users := 0
	for _, e := range s.Entries {
		if e.Kind == EntryUser {
			users++
		}
	}
	for k := range users {
		s.Meta.Checkpoints = append(s.Meta.Checkpoints, fmt.Sprintf("cp%d", k))
	}
	f := windowView(t, s, s).focus
	f.showEarlier()
	if len(f.asks) == 0 {
		t.Fatal("no user rows were built")
	}
	for _, u := range f.asks {
		want := 0
		fmt.Sscanf(u.text, "How are the sessions doing? (%d)", &want)
		if u.n != want/10 || !u.done {
			t.Errorf("%q restores to checkpoint %d, want %d", u.text, u.n, want/10)
		}
	}
}
