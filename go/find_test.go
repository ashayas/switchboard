package main

import (
	"testing"

	caution "github.com/nullentropy/caution"
)

func TestFindMarks(t *testing.T) {
	spans := []caution.Span{{Text: "Zaphod met "}, {Text: "ZAPHOD", Bold: true}, {Text: " on Magrathea"}}
	rs := findRanges(spans, "zaphod")
	if len(rs) != 2 || rs[1] != [2]int{11, 17} {
		t.Fatalf("ranges %v", rs)
	}
	out := markSpans(spans, rs, 1)
	want := []caution.Span{
		{Text: "Zaphod", Bg: "$needBg", Color: "$ink"},
		{Text: " met "},
		{Text: "ZAPHOD", Bold: true, Bg: "$stNeed", Color: "$bg"},
		{Text: " on Magrathea"},
	}
	if len(out) != len(want) {
		t.Fatalf("got %+v", out)
	}
	for i := range want {
		if out[i] != want[i] {
			t.Fatalf("span %d: got %+v want %+v", i, out[i], want[i])
		}
	}
	across := markSpans(spans, findRanges(spans, "met zap"), -1)
	if across[1].Text != "met " || across[2].Text != "ZAP" || across[2].Bg != "$needBg" || across[3].Text != "HOD" {
		t.Fatalf("across spans %+v", across)
	}
}
