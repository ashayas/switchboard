package main

import (
	"testing"

	caution "github.com/nullentropy/caution"
)

func openView(open *Agent, d *Agent) *View {
	v := &View{hub: &Hub{Dispatcher: d}, cmd: caution.TextField(""), body: caution.Panel(),
		header: caution.Panel(), statsRow: caution.Panel(), compact: caution.Panel(), headBrand: caution.HStack()}
	v.shell = caution.Panel()
	v.body.Add(v.shell)
	v.header.Kids(v.headBrand, v.compact)
	v.focus = &focusView{v: v, a: open, node: caution.Panel(), composer: caution.Textarea(""), tray: newTray(v, "$panel")}
	v.shell.Add(v.focus.node)
	v.showDialog(caution.Panel())
	return v
}

func demoHeaderLayout(width, inset float64, slim bool) headerLayout {
	return headerLayout{width: width, inset: inset, slim: slim,
		titleW: textW(appName, 15, false), bigW: 3*(statW+statGap) + max(statW, textW("$0.34", 22, false)),
		compactW: spacedTextW("● Needs you 1     ● Working 5     $0.34", 12),
		limitsW:  2*160 + limitsGap, chipW: 130}
}

func headerItems(s headerShow) int {
	n := 0
	for _, on := range []bool{s.bigStats, s.stats, s.brand, s.title, s.limits, s.update, s.chip, s.clean} {
		if on {
			n++
		}
	}
	return n
}

func TestHeaderNeverOverlapsAtAnyWidth(t *testing.T) {
	for _, crowded := range []bool{false, true} {
		for _, inset := range []float64{0, 72} {
			for _, slim := range []bool{false, true} {
				prev := -1
				for w := 0.0; w <= 3000; w++ {
					l := demoHeaderLayout(w, inset, slim)
					if crowded {
						l.limitsW = 3*160 + 2*limitsGap
						l.updateBtnW = cleanIconW
						l.cleanW = cleanIconW
					}
					s := l.fit()
					if !l.fits(s) && (s.brand || s.stats || s.limits || s.update || s.chip || s.clean) {
						t.Fatalf("crowded %v inset %v slim %v width %v: %+v overlaps", crowded, inset, slim, w, s)
					}
					if n := headerItems(s); n < prev {
						t.Fatalf("crowded %v inset %v slim %v width %v: shows %d items, one point narrower showed %d", crowded, inset, slim, w, n, prev)
					} else {
						prev = n
					}
				}
			}
		}
	}
}

func TestHeaderCompactsStatsBeforeDroppingAnything(t *testing.T) {
	cases := []struct {
		w    float64
		want headerShow
	}{
		{1900, headerShow{bigStats: true, stats: true, brand: true, title: true, limits: true, update: true}},
		{1000, headerShow{stats: true, brand: true, title: true, limits: true, update: true}},
		{800, headerShow{stats: true, brand: true, title: true, update: true, chip: true}},
		{640, headerShow{stats: true, brand: true, update: true, chip: true}},
		{300, headerShow{brand: true}},
	}
	for _, c := range cases {
		if got := demoHeaderLayout(c.w, 72, false).fit(); got != c.want {
			t.Errorf("width %v: %+v, want %+v", c.w, got, c.want)
		}
	}
}

func TestANarrowHeaderFoldsEveryMeterIntoOneChip(t *testing.T) {
	for w := 0.0; w <= 2000; w++ {
		l := demoHeaderLayout(w, 72, false)
		s := l.fit()
		if !s.stats {
			continue
		}
		if !s.limits && !s.chip {
			t.Fatalf("width %v: the meters are gone and no chip stands in for them: %+v", w, s)
		}
	}
}

func TestTheChipShowsTheWorstMeter(t *testing.T) {
	all := map[string]Limits{
		"claude": {Five: 20, Week: 4, HasFive: true, HasWeek: true},
		"codex":  {Five: 61, Week: 96, HasFive: true, HasWeek: true},
	}
	label, used := worstLimit(all)
	if label != "Codex 7d" || used != 96 {
		t.Fatalf("worst meter %q at %v, want Codex 7d at 96", label, used)
	}
}
