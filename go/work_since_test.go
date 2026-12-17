package main

import (
	"slices"
	"testing"
	"time"
)

func TestWorkWindow(t *testing.T) {
	loc := time.FixedZone("Magrathea", 2*3600)
	monday := time.Date(2026, 12, 7, 10, 42, 0, 0, loc)
	day := func(d int) time.Time { return time.Date(2026, 12, d, 0, 0, 0, 0, loc) }
	cases := []struct {
		since, until string
		from, to     time.Time
	}{
		{"yesterday", "", day(4), day(5)},
		{"Yesterday", "today", day(4), day(8)},
		{"monday", "", time.Date(2026, 11, 30, 0, 0, 0, 0, loc), monday},
		{"fri", "", day(4), monday},
		{"today", "", day(7), monday},
		{"2026-12-03", "2026-12-04", day(3), day(5)},
		{"2026-12-06T08:00:00+02:00", "", time.Date(2026, 12, 6, 8, 0, 0, 0, loc), monday},
	}
	for _, c := range cases {
		from, to, err := workWindow(c.since, c.until, monday)
		if err != nil || !from.Equal(c.from) || !to.Equal(c.to) {
			t.Errorf("%q to %q: got %v to %v, %v; want %v to %v", c.since, c.until, from, to, err, c.from, c.to)
		}
	}
	sunday := time.Date(2026, 12, 6, 9, 0, 0, 0, loc)
	if from, _, _ := workWindow("yesterday", "", sunday); !from.Equal(day(4)) {
		t.Errorf("yesterday on a Sunday is %v, want Friday", from)
	}
	for _, bad := range [][2]string{{"lunchtime", ""}, {"today", "yesterday"}} {
		if _, _, err := workWindow(bad[0], bad[1], monday); err == nil {
			t.Errorf("%q to %q: want an error", bad[0], bad[1])
		}
	}
}

func TestWindowWork(t *testing.T) {
	from := time.Date(2026, 12, 4, 0, 0, 0, 0, time.UTC)
	to := from.AddDate(0, 0, 1)
	at := func(h int) time.Time { return from.Add(time.Duration(h) * time.Hour) }
	ask := []Question{{Question: "Bring a towel?"}}
	s := Snapshot{State: Done, Meta: Meta{Title: "Heart of Gold", Created: at(-30)}, Entries: []Entry{
		{Kind: EntryAssistant, Text: "old reply", At: at(-20)},
		{Kind: EntryTool, Questions: ask, Detail: "Always", At: at(-19)},
		{Kind: EntryUser, Text: "improbability drive", At: at(9)},
		{Kind: EntryTool, Questions: ask, Detail: "Yes", At: at(10)},
		{Kind: EntryAssistant, Text: "42", At: at(11)},
	}}
	ws, qs, ok := windowWork(s, from, to)
	if !ok || ws.reply != "42" || !slices.Equal(ws.tags, []string{"finished"}) || len(qs) != 1 || qs[0].answer != "Yes" {
		t.Fatalf("got %+v %+v %v", ws, qs, ok)
	}

	s.Entries = append(s.Entries, Entry{Kind: EntryAssistant, Text: "so long", At: at(30)})
	if ws, _, _ := windowWork(s, from, to); ws.reply != "42" || !slices.Equal(ws.tags, []string{"worked in"}) || ws.state != "" {
		t.Errorf("work after the window: got %+v", ws)
	}

	s.Entries = []Entry{{Kind: EntryAssistant, Text: "undated", At: time.Time{}}}
	if _, _, ok := windowWork(s, from, to); ok {
		t.Error("undated entries of a session started before the window count")
	}
	s.Meta.Created = at(2)
	if ws, _, ok := windowWork(s, from, to); !ok || ws.reply != "undated" || !slices.Contains(ws.tags, "started") {
		t.Errorf("session started in the window: got %+v %v", ws, ok)
	}
}
