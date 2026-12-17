package main

import (
	"slices"
	"testing"
)

const sampleLog = `# Changelog

## Unreleased

- next

## 0.3.0

- three

## 0.10.0

- ten

## v0.2.0

- two

## 0.1.0

- one
`

func versions(rels []release) []string {
	var out []string
	for _, r := range rels {
		out = append(out, r.version)
	}
	return out
}

func TestParseChangelog(t *testing.T) {
	rels := parseChangelog(sampleLog)
	if got, want := versions(rels), []string{"0.10.0", "0.3.0", "0.2.0", "0.1.0"}; !slices.Equal(got, want) {
		t.Fatalf("versions %v, want %v", got, want)
	}
	if rels[1].notes != "- three" {
		t.Fatalf("notes %q", rels[1].notes)
	}
}

func TestChangesSince(t *testing.T) {
	rels := parseChangelog(sampleLog)
	for _, c := range []struct {
		last, cur string
		want      []string
	}{
		{"0.1.0", "0.3.0", []string{"0.3.0", "0.2.0"}},
		{"0.2.0", "0.3.0", []string{"0.3.0"}},
		{"", "0.3.0", []string{"0.3.0"}},
		{"dev", "0.3.0", []string{"0.3.0"}},
		{"0.3.0", "0.3.0", nil},
		{"0.10.0", "0.3.0", nil},
		{"0.1.0", "dev", nil},
		{"0.3.0", "0.4.0", nil},
	} {
		if got := versions(changesSince(rels, c.last, c.cur)); !slices.Equal(got, c.want) {
			t.Errorf("changesSince(%q, %q) = %v, want %v", c.last, c.cur, got, c.want)
		}
	}
}
