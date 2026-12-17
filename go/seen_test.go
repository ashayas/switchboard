package main

import (
	"testing"
	"time"
)

func TestNewSince(t *testing.T) {
	t0 := time.Date(2026, 12, 9, 10, 0, 0, 0, time.UTC)
	at := func(m int) time.Time { return t0.Add(time.Duration(m) * time.Minute) }
	es := []Entry{
		{Kind: EntryUser, Text: "hi", At: at(0)},
		{Kind: EntryAssistant, Text: "hello", At: at(1)},
		{Kind: EntryUser, Text: "more", At: at(5)},
		{Kind: EntryTool, Tool: "Bash", At: at(6)},
		{Kind: EntryNote, Text: "note", At: at(6)},
		{Kind: EntryUser, Text: "[switchboard] done", From: "switchboard", At: at(7)},
		{Kind: EntryAssistant, Text: "ok", At: at(8)},
		{Kind: EntryAssistant, Text: "old replay"},
	}
	for _, c := range []struct {
		seen time.Time
		want int
	}{
		{time.Time{}, -1},
		{at(0), 1},
		{at(1), 5},
		{at(7), 6},
		{at(8), -1},
	} {
		if got := newSince(es, c.seen); got != c.want {
			t.Errorf("newSince(%v) = %d, want %d", c.seen.Sub(t0), got, c.want)
		}
	}
}
