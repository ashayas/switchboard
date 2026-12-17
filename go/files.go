package main

import (
	"log"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"strings"

	caution "github.com/nullentropy/caution"

	"switchboard/platform"
)

var (
	pathRE = regexp.MustCompile("file://[^\\s<>\"'`]+" +
		`|(?:~|\.{1,2})?(?:/[\w.@+-]+)+/?(?::\d+){0,2}` +
		`|[\w.@+-]+(?:/[\w.@+-]+)+/?(?::\d+){0,2}` +
		`|[\w@+-][\w.@+-]*\.[A-Za-z]\w*(?::\d+){0,2}`)
	lineTailRE = regexp.MustCompile(`(?::\d+){1,2}$`)
)

type fileLinker struct {
	cwd, home string
	exists    func(string) bool
}

func newFileLinker(m Meta) *fileLinker {
	if m.Host != "" || m.Cloud != nil {
		return nil
	}
	home, _ := os.UserHomeDir()
	return &fileLinker{cwd: m.Cwd, home: home, exists: func(p string) bool {
		_, err := os.Stat(p)
		return err == nil
	}}
}

func (fl *fileLinker) resolve(raw string) (string, bool) {
	p := lineTailRE.ReplaceAllString(raw, "")
	switch {
	case strings.HasPrefix(p, "file://"):
		u, err := url.Parse(p)
		if err != nil || (u.Host != "" && u.Host != "localhost") {
			return "", false
		}
		p = u.Path
	case p == "~" || strings.HasPrefix(p, "~/"):
		if fl.home == "" {
			return "", false
		}
		p = filepath.Join(fl.home, p[1:])
	case !filepath.IsAbs(p):
		if fl.cwd == "" {
			return "", false
		}
		p = filepath.Join(fl.cwd, p)
	}
	if p == "" || !filepath.IsAbs(p) {
		return "", false
	}
	p = filepath.Clean(p)
	if !fl.exists(p) {
		return "", false
	}
	return p, true
}

func fileURL(p string) string { return (&url.URL{Scheme: "file", Path: p}).String() }

func pathStart(s string, at int) bool {
	if at == 0 {
		return true
	}
	c := s[at-1]
	return !(c == '_' || c == ':' || c == '/' || c == '\\' || c >= '0' && c <= '9' || c >= 'A' && c <= 'Z' || c >= 'a' && c <= 'z' || c >= 0x80)
}

func (fl *fileLinker) pathSpans(sp caution.Span) []caution.Span {
	var out []caution.Span
	last := 0
	for _, loc := range pathRE.FindAllStringIndex(sp.Text, -1) {
		if !pathStart(sp.Text, loc[0]) {
			continue
		}
		raw := trimURLTail(sp.Text[loc[0]:loc[1]])
		p, ok := fl.resolve(raw)
		if !ok {
			continue
		}
		if loc[0] > last {
			out = append(out, withText(sp, sp.Text[last:loc[0]]))
		}
		l := asLink(sp, raw, fileURL(p))
		l.Tip = p
		out = append(out, l)
		last = loc[0] + len(raw)
	}
	if last < len(sp.Text) || len(out) == 0 {
		out = append(out, withText(sp, sp.Text[last:]))
	}
	return out
}

func (fl *fileLinker) linkSpans(sp caution.Span) []caution.Span {
	spans := linkSpans(sp)
	if fl == nil {
		return spans
	}
	var out []caution.Span
	for _, s := range spans {
		if s.Action != "" {
			out = append(out, s)
			continue
		}
		out = append(out, fl.pathSpans(s)...)
	}
	return out
}

func (fl *fileLinker) target(raw string) (string, string, bool) {
	if openableURL(raw) {
		return raw, raw, true
	}
	if fl == nil {
		return "", "", false
	}
	p, ok := fl.resolve(raw)
	if !ok {
		return "", "", false
	}
	return fileURL(p), p, true
}

func openFileLink(raw string) bool {
	u, err := url.Parse(raw)
	if err != nil || u.Scheme != "file" || u.Path == "" {
		return false
	}
	if _, err := os.Stat(u.Path); err != nil {
		return true
	}
	if err := platform.OpenFile(u.Path); err != nil {
		log.Printf("open %s: %v", u.Path, err)
	}
	return true
}
