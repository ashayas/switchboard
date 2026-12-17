package main

import "testing"

func TestUserTurn(t *testing.T) {
	for from, want := range map[string]bool{
		"":                    true,
		"dispatcher":          false,
		"switchboard":         false,
		"script:deep-thought": false,
	} {
		if got := userTurn(turnSource([]Queued{{Text: "42", From: from}})); got != want {
			t.Errorf("from %q: userTurn = %v, want %v", from, got, want)
		}
	}
	if userTurn(turnSource([]Queued{{From: "arthur"}, {From: "dispatcher"}})) {
		t.Error("a turn the dispatcher shared with the user counted as the user's")
	}
}
