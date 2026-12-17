package opmem

import (
	"slices"
	"strings"
	"unicode"
)

func Search(entries []Entry, query string, limit int) []Entry {
	words := slices.Compact(slices.Sorted(slices.Values(strings.FieldsFunc(strings.ToLower(query), func(r rune) bool {
		return !unicode.IsLetter(r) && !unicode.IsDigit(r)
	}))))
	type hit struct {
		e     Entry
		score int
	}
	var hits []hit
	for _, e := range entries {
		text := strings.ToLower(e.Body + " " + e.Repo)
		n := 0
		for _, w := range words {
			if strings.Contains(text, w) {
				n++
			}
		}
		if n > 0 || len(words) == 0 {
			hits = append(hits, hit{e, n})
		}
	}
	slices.SortStableFunc(hits, func(a, b hit) int {
		if a.score != b.score {
			return b.score - a.score
		}
		return b.e.Updated.Compare(a.e.Updated)
	})
	if limit > 0 && len(hits) > limit {
		hits = hits[:limit]
	}
	out := make([]Entry, len(hits))
	for i, h := range hits {
		out[i] = h.e
	}
	return out
}
