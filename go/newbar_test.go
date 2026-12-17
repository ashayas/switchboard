package main

import "testing"

func TestPromptRows(t *testing.T) {
	for _, c := range []struct {
		text string
		cols int
		want int
	}{
		{"", 40, 1},
		{"short", 40, 1},
		{"a\nb\nc", 40, 3},
		{string(make([]rune, 81)), 40, 3},
		{"x\n\n\n\n\n\n\n\n\n\n\n", 40, barMaxRow},
	} {
		if got := promptRows(c.text, c.cols); got != c.want {
			t.Errorf("promptRows(%q, %d) = %d, want %d", c.text, c.cols, got, c.want)
		}
	}
}
