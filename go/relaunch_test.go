package main

import (
	"slices"
	"testing"
)

func TestRelaunchLink(t *testing.T) {
	got := relaunchArgs([]string{"-claude", "/opt/deep-thought", "switchboard://install?name=marvin"})
	if want := []string{"-claude", "/opt/deep-thought"}; !slices.Equal(got, want) {
		t.Fatalf("relaunchArgs = %q, want %q", got, want)
	}
}
