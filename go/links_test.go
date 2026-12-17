package main

import (
	"slices"
	"testing"

	caution "github.com/nullentropy/caution"
)

func foundLinks(spans []caution.Span) []string {
	var out []string
	for _, sp := range spans {
		if sp.Action != "" {
			out = append(out, sp.Text+" -> "+sp.Action)
		}
	}
	return out
}

func TestLinks(t *testing.T) {
	for _, c := range []struct {
		md   string
		want []string
	}{
		{"Deep Thought opened a PR at https://h2g2.example/pull/42", []string{"https://h2g2.example/pull/42 -> https://h2g2.example/pull/42"}},
		{"Read https://h2g2.example/towel.", []string{"https://h2g2.example/towel -> https://h2g2.example/towel"}},
		{"Arthur, Ford (see https://h2g2.example/vogon), and Trillian", []string{"https://h2g2.example/vogon -> https://h2g2.example/vogon"}},
		{"Zaphod: https://h2g2.example/wiki/Zaphod_(president), twice", []string{"https://h2g2.example/wiki/Zaphod_(president) -> https://h2g2.example/wiki/Zaphod_(president)"}},
		{"Ask `https://h2g2.example/marvin` why", []string{"https://h2g2.example/marvin -> https://h2g2.example/marvin"}},
		{"```\ncurl https://h2g2.example/babel-fish\n```", []string{"https://h2g2.example/babel-fish -> https://h2g2.example/babel-fish"}},
		{"See [the Guide](https://h2g2.example/guide).", []string{"the Guide -> https://h2g2.example/guide"}},
		{"[Magrathea](https://h2g2.example/wiki/Magrathea_(planet))", []string{"Magrathea -> https://h2g2.example/wiki/Magrathea_(planet)"}},
		{"[write to Slartibartfast](mailto:slarti@h2g2.example)", []string{"write to Slartibartfast -> mailto:slarti@h2g2.example"}},
		{"Edit [engine.go](./drive/engine.go) and [panic](javascript:alert(42))", nil},
		{"The answer is 42.", nil},
	} {
		if got := foundLinks(markdownSpans(c.md)); !slices.Equal(got, c.want) {
			t.Errorf("%q: links %q, want %q", c.md, got, c.want)
		}
	}
}

func TestLinksSurviveClipping(t *testing.T) {
	spans := clipSpans(textSpans("Ford opened https://h2g2.example/pull/4242424242 for review"), 30)
	if got, want := spanText(spans), "Ford opened https://h2g2.exam…"; got != want {
		t.Fatalf("clipped to %q, want %q", got, want)
	}
	if got, want := foundLinks(spans), []string{"https://h2g2.exam -> https://h2g2.example/pull/4242424242"}; !slices.Equal(got, want) {
		t.Fatalf("clipped links %q, want %q", got, want)
	}
}
