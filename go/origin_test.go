package main

import "testing"

func TestMessageOrigin(t *testing.T) {
	a := &Agent{Meta: Meta{Parent: "dispatcher", Brief: "Find the towel."}}
	a.noteOrigins([]Queued{{Text: "Find the towel.", From: "dispatcher"}}, "Find the towel.")
	a.noteOrigins([]Queued{{Text: "Check the pockets.", From: "dispatcher"}}, "Check the pockets.")
	a.noteOrigins([]Queued{{Text: "Mostly harmless."}}, "[switchboard] Files restored.\n\nMostly harmless.")
	a.noteOrigins([]Queued{{Text: "Don't panic.", From: "dispatcher"}, {Text: "Bring a towel.", From: "dispatcher"}}, "Don't panic.\n\nBring a towel.")
	if len(a.Meta.Origins) != 5 {
		t.Errorf("stored %v, want only what the text cannot show", a.Meta.Origins)
	}
	for text, want := range map[string]string{
		"Find the towel.":                                   "dispatcher",
		"Check the pockets.":                                "dispatcher",
		"Don't panic.\n\nBring a towel.":                    "dispatcher",
		"[switchboard] Files restored.\n\nMostly harmless.": "user",
		"[switchboard] Deep Thought finished its turn.":     "switchboard",
		"Mostly harmless.":                                  "",
	} {
		if got := messageOrigin(a.Meta, text); got != want {
			t.Errorf("messageOrigin(%q) = %q, want %q", text, got, want)
		}
	}
}
