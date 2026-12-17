package main

import (
	"cmp"
	"strings"
)

func searchWords(q string) []string { return strings.Fields(strings.ToLower(q)) }

func archivedPrompt(m Meta) string { return cmp.Or(m.Prompt, m.Brief) }

func searchFolder(m Meta) string {
	if m.Host == "" {
		return shortPath(m.Cwd)
	}
	return m.Cwd
}

func searchSession(s Snapshot, words []string) (bool, string) {
	m := s.Meta
	prompt := archivedPrompt(m)
	hay := strings.ToLower(strings.Join([]string{m.Title, prompt, m.Goal, searchFolder(m), cmp.Or(s.Branch, m.WorkBranch)}, "\n"))
	if !containsAll(hay, words) {
		return false, ""
	}
	if len(words) == 0 || containsAll(strings.ToLower(m.Title), words) {
		return true, ""
	}
	return true, snippet(prompt, words, 90)
}

func containsAll(hay string, words []string) bool {
	for _, w := range words {
		if !strings.Contains(hay, w) {
			return false
		}
	}
	return true
}

func snippet(text string, words []string, n int) string {
	text = strings.Join(strings.Fields(text), " ")
	low := strings.ToLower(text)
	if len(low) != len(text) {
		return ""
	}
	at := -1
	for _, w := range words {
		if i := strings.Index(low, w); i >= 0 && (at < 0 || i < at) {
			at = i
		}
	}
	if at < 0 {
		return ""
	}
	r := []rune(text)
	start := len([]rune(text[:at])) - n/3
	pre := "…"
	if start <= 0 {
		start, pre = 0, ""
	}
	end, post := start+n, "…"
	if end >= len(r) {
		end, post = len(r), ""
	}
	return pre + string(r[start:end]) + post
}
