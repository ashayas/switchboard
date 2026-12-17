package main

import (
	"net/url"
	"regexp"
	"strings"
	"unicode"
	"unicode/utf8"

	caution "github.com/nullentropy/caution"
)

var bareURLRE = regexp.MustCompile("(?i)https?://[^\\s<>\"`]+")

func openableURL(raw string) bool {
	u, err := url.Parse(raw)
	if err != nil {
		return false
	}
	switch u.Scheme {
	case "http", "https":
		return u.Host != ""
	case "mailto":
		return u.Opaque != ""
	}
	return false
}

func (v *View) openLink(raw string) {
	if openableURL(raw) {
		v.s.OpenURL(raw)
		return
	}
	openFileLink(raw)
}

func trimURLTail(u string) string {
	for u != "" {
		last := u[len(u)-1]
		switch {
		case strings.IndexByte(".,;:!?'*_~", last) >= 0:
		case last == ')' && strings.Count(u, "(") < strings.Count(u, ")"):
		case last == ']' && strings.Count(u, "[") < strings.Count(u, "]"):
		default:
			return u
		}
		u = u[:len(u)-1]
	}
	return u
}

func asLink(sp caution.Span, text, target string) caution.Span {
	sp.Text, sp.Color, sp.Underline, sp.Action, sp.Tip = text, "$accent", true, target, target
	return sp
}

func withText(sp caution.Span, text string) caution.Span {
	sp.Text = text
	return sp
}

func linkSpans(sp caution.Span) []caution.Span {
	var out []caution.Span
	last := 0
	for _, loc := range bareURLRE.FindAllStringIndex(sp.Text, -1) {
		target := trimURLTail(sp.Text[loc[0]:loc[1]])
		if !openableURL(target) {
			continue
		}
		if loc[0] > last {
			out = append(out, withText(sp, sp.Text[last:loc[0]]))
		}
		out = append(out, asLink(sp, target, target))
		last = loc[0] + len(target)
	}
	if last < len(sp.Text) || len(out) == 0 {
		out = append(out, withText(sp, sp.Text[last:]))
	}
	return out
}

func textSpans(text string) []caution.Span { return linkSpans(caution.Span{Text: text}) }

func plainSpans(text string) []caution.Span { return []caution.Span{{Text: text}} }

func oneLineSpans(spans []caution.Span) []caution.Span {
	var out []caution.Span
	for _, sp := range spans {
		if len(out) == 0 {
			sp.Text = strings.TrimLeftFunc(sp.Text, unicode.IsSpace)
			if sp.Text == "" {
				continue
			}
		}
		head, _, cut := strings.Cut(sp.Text, "\n")
		sp.Bg = ""
		out = append(out, withText(sp, head))
		if cut {
			out = append(out, caution.Span{Text: " …"})
			break
		}
	}
	if n := len(out); n > 0 && out[n-1].Text != " …" {
		out[n-1].Text = strings.TrimRightFunc(out[n-1].Text, unicode.IsSpace)
	}
	if spanLen(out) > 160 {
		return append(keepRunes(out, 160), caution.Span{Text: "…"})
	}
	return out
}

func keepRunes(spans []caution.Span, n int) []caution.Span {
	var out []caution.Span
	for _, sp := range spans {
		r := []rune(sp.Text)
		if len(r) >= n {
			return append(out, withText(sp, string(r[:n])))
		}
		out = append(out, sp)
		n -= len(r)
	}
	return out
}

func collapseSpans(spans []caution.Span) []caution.Span {
	var flat []caution.Span
	pending, started := false, false
	for _, sp := range spans {
		var b strings.Builder
		for _, r := range sp.Text {
			if unicode.IsSpace(r) {
				pending = started
				continue
			}
			if pending {
				if sp.Action != "" && b.Len() == 0 && len(flat) > 0 {
					flat[len(flat)-1].Text += " "
				} else {
					b.WriteByte(' ')
				}
				pending = false
			}
			b.WriteRune(r)
			started = true
		}
		if b.Len() > 0 {
			sp.Bg = ""
			flat = append(flat, withText(sp, b.String()))
		}
	}
	return flat
}

func clipSpans(spans []caution.Span, n int) []caution.Span {
	flat := collapseSpans(spans)
	if spanLen(flat) <= n {
		return flat
	}
	return append(keepRunes(flat, max(n-1, 1)), caution.Span{Text: "…"})
}

func reflowSpans(spans []caution.Span, shown string) []caution.Span {
	runes := []rune(shown)
	var out []caution.Span
	at := 0
	for _, sp := range spans {
		if at >= len(runes) {
			break
		}
		end := min(at+utf8.RuneCountInString(sp.Text), len(runes))
		out = append(out, withText(sp, string(runes[at:end])))
		at = end
	}
	if at < len(runes) {
		out = append(out, caution.Span{Text: string(runes[at:])})
	}
	return out
}

func linkText(spans []caution.Span, open func(string)) *caution.Node {
	return caution.RichText(spans...).OnSpanClick(open)
}

func previewText(spans []caution.Span, open func(string)) *caution.Node {
	return linkText(spans, open).ClickThrough().SingleLine().Clips()
}
