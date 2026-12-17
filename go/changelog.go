package main

import (
	_ "embed"
	"fmt"
	"slices"
	"strings"

	caution "github.com/nullentropy/caution"

	"switchboard/update"
)

//go:embed CHANGELOG.md
var changelogText string

type release struct {
	version, notes string
}

func parseChangelog(text string) []release {
	var out []release
	cur := -1
	for _, ln := range strings.Split(text, "\n") {
		if h, ok := strings.CutPrefix(ln, "## "); ok {
			cur = -1
			v := strings.TrimPrefix(strings.TrimSpace(h), "v")
			if _, ok := update.ParseTag(v); ok {
				out = append(out, release{version: v})
				cur = len(out) - 1
			}
			continue
		}
		if cur >= 0 {
			out[cur].notes += ln + "\n"
		}
	}
	for i := range out {
		out[i].notes = strings.TrimSpace(out[i].notes)
	}
	slices.SortStableFunc(out, func(a, b release) int {
		switch {
		case update.NewerTag(b.version, a.version):
			return -1
		case update.NewerTag(a.version, b.version):
			return 1
		}
		return 0
	})
	return out
}

func sameTag(a, b string) bool {
	_, ok := update.ParseTag(a)
	return ok && !update.NewerTag(a, b) && !update.NewerTag(b, a)
}

func changesSince(rels []release, last, cur string) []release {
	if _, ok := update.ParseTag(cur); !ok || sameTag(last, cur) {
		return nil
	}
	_, known := update.ParseTag(last)
	var out []release
	for _, r := range rels {
		if update.NewerTag(cur, r.version) || r.notes == "" {
			continue
		}
		if known && update.NewerTag(last, r.version) || !known && sameTag(r.version, cur) {
			out = append(out, r)
		}
	}
	return out
}

func changesUpTo(rels []release, cur string) []release {
	_, ok := update.ParseTag(cur)
	var out []release
	for _, r := range rels {
		if r.notes != "" && (!ok || !update.NewerTag(cur, r.version)) {
			out = append(out, r)
		}
	}
	return out
}

func (h *Hub) noteVersion() {
	if _, ok := update.ParseTag(version); ok && h.path != "" && h.Settings().LastVersion != version {
		h.UpdateSettings(func(s *Settings) { s.LastVersion = version })
	}
}

func (h *Hub) takeNews() []release {
	if _, ok := update.ParseTag(version); !ok || h.path == "" || h.Settings().LastVersion == version {
		return nil
	}
	last := version
	h.UpdateSettings(func(s *Settings) { last, s.LastVersion = s.LastVersion, version })
	return changesSince(parseChangelog(changelogText), last, version)
}

func (v *View) checkNews() {
	if v.newsChecked || v.sample || v.dialog != nil || v.settings != nil || v.tour != nil {
		return
	}
	v.newsChecked = true
	if rels := v.hub.takeNews(); len(rels) > 0 {
		v.showNews("What's new in Switchboard "+strings.TrimPrefix(version, "v"), rels)
	}
}

func (v *View) showAllNews() {
	rels := changesUpTo(parseChangelog(changelogText), version)
	if len(rels) == 0 {
		v.updateDialog("What's new", "There are no release notes in this build.")
		return
	}
	v.showNews("What's new", rels)
}

func (v *View) showNews(title string, rels []release) {
	var b strings.Builder
	lines := 0
	for i, r := range rels {
		if i > 0 {
			b.WriteString("\n")
		}
		fmt.Fprintf(&b, "## %s\n%s\n", r.version, r.notes)
		lines += 2 + strings.Count(r.notes, "\n") + 1
	}
	h := min(520, 110+22*float64(lines))
	v.showDialog(caution.Dialog(title).CardSize(520, h).Kids(
		caution.Scroll().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(12), Bottom: px(64)}).Kids(
			caution.VStack().Align("stretch").Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)}).Kids(
				linkText(markdownSpans(b.String()), v.openLink).FontSize(13).Selectable())),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(18)}).Kids(
			caution.Button("Close").Primary().OnClick(v.closeDialog)),
	))
}
