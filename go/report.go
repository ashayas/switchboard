package main

import (
	"bytes"
	"encoding/base64"
	"fmt"
	"image"
	"image/png"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"strings"
	"time"
	"unicode"

	caution "github.com/nullentropy/caution"

	"switchboard/platform"
)

const (
	reportNewIssue = "https://github.com/nullentropy/switchboard/issues/new"
	reportMaxURL   = 8000
	reportLogLines = 80
	reportLogBytes = 64 << 10
	reportTitleMax = 80
)

var (
	homePaths    = regexp.MustCompile(`(/Users/|/home/)[^/\s"':;,)\]]+|[A-Za-z]:\\Users\\[^\\\s"':;,)\]]+`)
	bearerTokens = regexp.MustCompile(`(?i)\b(bearer|basic|token)(\s+)[A-Za-z0-9._~+/=-]{8,}`)
	secretValues = regexp.MustCompile(`(?i)\b([a-z0-9_-]*(?:token|secret|password|passwd|api[_-]?key|access[_-]?key|private[_-]?key|auth|credential|cookie)[a-z0-9_-]*)("?\s*[:=]\s*"?)[^\s"'&,;]+`)
	knownTokens  = regexp.MustCompile(`\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-[A-Za-z0-9_-]{16,}|xox[abprs]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{30,}|eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+)`)
	longWords    = regexp.MustCompile(`[A-Za-z0-9_+=-]{32,}`)
)

const redacted = "[redacted]"

func redactLine(line, home string) string {
	if home != "" && home != "/" {
		line = strings.ReplaceAll(line, home, "~")
		if real, err := filepath.EvalSymlinks(home); err == nil && real != home {
			line = strings.ReplaceAll(line, real, "~")
		}
	}
	line = homePaths.ReplaceAllString(line, "~")
	line = knownTokens.ReplaceAllString(line, redacted)
	line = bearerTokens.ReplaceAllString(line, "${1}${2}"+redacted)
	line = secretValues.ReplaceAllString(line, "${1}${2}"+redacted)
	return longWords.ReplaceAllStringFunc(line, func(w string) string {
		if looksRandom(w) {
			return redacted
		}
		return w
	})
}

func looksRandom(w string) bool {
	var digit, lower, upper, nonHex bool
	for _, r := range w {
		switch {
		case unicode.IsDigit(r):
			digit = true
		case unicode.IsLower(r):
			lower = true
			nonHex = nonHex || r > 'f'
		case unicode.IsUpper(r):
			upper = true
			nonHex = nonHex || r > 'F'
		}
	}
	return digit && !nonHex || digit && lower && upper
}

func redactLog(lines []string, home string) []string {
	out := make([]string, len(lines))
	for i, l := range lines {
		out[i] = redactLine(l, home)
	}
	return out
}

func logTail(path string, n int) []string {
	f, err := os.Open(path)
	if err != nil {
		return nil
	}
	defer f.Close()
	st, err := f.Stat()
	if err != nil || st.Size() == 0 {
		return nil
	}
	off := max(0, st.Size()-reportLogBytes)
	buf := make([]byte, st.Size()-off)
	if _, err := f.ReadAt(buf, off); err != nil {
		return nil
	}
	lines := strings.Split(strings.TrimRight(strings.ToValidUTF8(string(buf), "?"), "\n"), "\n")
	if off > 0 && len(lines) > 1 {
		lines = lines[1:]
	}
	if len(lines) > n {
		lines = lines[len(lines)-n:]
	}
	return lines
}

func reportTitle(text string) string {
	for _, l := range strings.Split(text, "\n") {
		l = strings.Join(strings.Fields(l), " ")
		if l == "" {
			continue
		}
		r := []rune(l)
		if len(r) <= reportTitleMax {
			return l
		}
		cut := string(r[:reportTitleMax-1])
		if i := strings.LastIndex(cut, " "); i > reportTitleMax/2 {
			cut = cut[:i]
		}
		return cut + "…"
	}
	return "Problem report"
}

func reportEnv() string {
	return fmt.Sprintf("- Switchboard %s\n- %s/%s", strings.TrimPrefix(version, "v"), runtime.GOOS, runtime.GOARCH)
}

func reportBody(text, env string, logs []string, shot bool) string {
	var b strings.Builder
	b.WriteString(strings.TrimSpace(text))
	if shot {
		b.WriteString("\n\n### Screenshot\n\nSwitchboard put a screenshot of its window on your clipboard. Paste it here.")
	}
	b.WriteString("\n\n### Environment\n\n" + env)
	if len(logs) > 0 {
		joined := strings.Join(logs, "\n")
		fence := "```"
		for strings.Contains(joined, fence) {
			fence += "`"
		}
		fmt.Fprintf(&b, "\n\n### Log\n\nThe last %d lines of Switchboard's log.\n\n%stext\n%s\n%s", len(logs), fence, joined, fence)
	}
	return b.String()
}

func reportURL(text, env string, logs []string, shot bool) string {
	q := url.Values{"title": {reportTitle(text)}, "body": {reportBody(text, env, logs, shot)}}
	return reportNewIssue + "?" + q.Encode()
}

func fitLogs(text, env string, logs []string, shot bool) int {
	lo, hi := 0, len(logs)
	for lo < hi {
		mid := (lo + hi + 1) / 2
		if len(reportURL(text, env, logs[len(logs)-mid:], shot)) <= reportMaxURL {
			lo = mid
		} else {
			hi = mid - 1
		}
	}
	return lo
}

func issueURL(text, env string, logs []string, shot bool) (string, int) {
	n := fitLogs(text, env, logs, shot)
	return reportURL(text, env, logs[len(logs)-n:], shot), n
}

func (v *View) reportProblem() { v.openReport("") }

func (v *View) openReport(said string) {
	go func() {
		var shot []byte
		if platform.HasWindowShot {
			time.Sleep(250 * time.Millisecond)
			shot, _ = platform.WindowShot()
		}
		home, _ := os.UserHomeDir()
		logs := redactLog(logTail(platform.LogPath(), reportLogLines), home)
		v.s.Update(func() { v.showReport(said, logs, shot) })
	}()
}

func reportThumb(shot []byte, maxW, maxH int) (string, float64, float64) {
	img, _, err := image.Decode(bytes.NewReader(shot))
	if err != nil {
		return "", 0, 0
	}
	t := scaleTo(img, 2*maxW, 2*maxH)
	var buf bytes.Buffer
	if png.Encode(&buf, t) != nil {
		return "", 0, 0
	}
	b := t.Bounds()
	return "data:image/png;base64," + base64.StdEncoding.EncodeToString(buf.Bytes()), float64(b.Dx()) / 2, float64(b.Dy()) / 2
}

func (v *View) showReport(said string, logs []string, shot []byte) {
	env := reportEnv()
	errL := caution.Label("").FontSize(12).Color("$stFail")
	field := caution.Textarea(said).Rows(5).Placeholder("What happened, and what you expected to happen")
	logOn, shotOn := len(logs) > 0, false
	thumb, tw, th := "", 0.0, 0.0
	if len(shot) > 0 {
		thumb, tw, th = reportThumb(shot, 220, 110)
		shotOn = thumb != ""
	}
	hasShot := shotOn
	dim := func(s string) *caution.Node { return caution.Label(s).FontSize(13).Color("$inkDim") }
	logHead := dim("")
	logText := caution.VStack().Gap(2).Align("stretch").Anchor(caution.A{Left: px(0), Right: px(0), Top: px(0)})
	kept := func() int {
		return fitLogs(valueOf(field), env, logs, shotOn)
	}
	shown := -1
	sync := func() {
		if len(logs) == 0 {
			return
		}
		n := kept()
		if n == shown {
			return
		}
		shown = n
		logText.Clear()
		for _, l := range logs[len(logs)-n:] {
			logText.Add(caution.Label(l).FontSize(11).Mono().Color("$inkDim").Wrap().Selectable())
		}
		switch {
		case n == 0:
			logHead.SetText("The log does not fit in the link with your text, so none of it is included")
		case n < len(logs):
			logHead.SetText(fmt.Sprintf("The last %d lines of the log, as many as fit in the link", n))
		default:
			logHead.SetText(fmt.Sprintf("The last %d lines of the log", n))
		}
	}
	field.OnInput(func(string) { errL.SetText(""); sync() })

	const w = 640.0
	y := 16.0
	kids := []*caution.Node{
		dim("Switchboard opens a new issue on GitHub in your browser with this filled in. You review it there and submit it with your own GitHub account.").
			Wrap().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(y)}),
	}
	y += 46
	kids = append(kids, field.H(110).Anchor(caution.A{Left: px(20), Right: px(20), Top: px(y)}))
	y += 122
	kids = append(kids, dim("Also included: "+strings.ReplaceAll(strings.ReplaceAll(env, "- ", ""), "\n", " on ")+".").
		Anchor(caution.A{Left: px(20), Right: px(20), Top: px(y)}))
	y += 28
	if len(logs) > 0 {
		cb := caution.Checkbox("", true).OnToggle(func(b bool) { logOn = b })
		kids = append(kids,
			caution.HStack().Gap(8).Align("center").Anchor(caution.A{Left: px(20), Right: px(20), Top: px(y)}).Kids(cb, logHead),
			caution.Panel().Radius(6).Border("$edgeSoft", 1).Clips().Anchor(caution.A{Left: px(20), Right: px(20), Top: px(y + 28)}).H(160).Kids(
				caution.Scroll().Anchor(caution.A{Left: px(10), Right: px(6), Top: px(8), Bottom: px(8)}).Kids(logText)),
			dim("Home folder paths and anything that looks like a token are removed.").FontSize(11).Color("$inkFaint").
				Anchor(caution.A{Left: px(20), Right: px(20), Top: px(y + 194)}),
		)
		y += 222
	} else {
		kids = append(kids, dim("Switchboard's log is empty or could not be read, so no log lines are included.").
			Anchor(caution.A{Left: px(20), Right: px(20), Top: px(y)}))
		y += 32
	}
	if hasShot {
		cb := caution.Checkbox("", true).OnToggle(func(b bool) { shotOn = b; sync() })
		kids = append(kids,
			caution.HStack().Gap(8).Align("center").Anchor(caution.A{Left: px(20), Right: px(20), Top: px(y)}).Kids(cb,
				dim("A screenshot of this window. It goes on your clipboard for you to paste into the issue")),
			caution.Panel().W(tw).H(th).Radius(6).Border("$edgeSoft", 1).Clips().Anchor(caution.A{Left: px(48), Top: px(y + 30)}).Kids(
				caution.Image(thumb).W(tw).H(th).Anchor(fill())),
		)
		y += 30 + th + 12
	}
	send := func() {
		text := strings.TrimSpace(valueOf(field))
		if text == "" {
			errL.SetText("Write what happened.")
			return
		}
		var use []string
		if logOn {
			use = logs
		}
		if hasShot && shotOn {
			if err := platform.CopyImage(shot); err != nil {
				errL.SetText("Could not put the screenshot on the clipboard: " + err.Error())
				return
			}
		}
		u, _ := issueURL(text, env, use, hasShot && shotOn)
		openURL(u)
		v.closeDialog()
		if hasShot && shotOn {
			v.toast("Opened a new issue on GitHub. The screenshot is on your clipboard: paste it into the issue.")
		} else {
			v.toast("Opened a new issue on GitHub.")
		}
	}
	sync()
	kids = append(kids,
		errL.Anchor(caution.A{Left: px(20), Right: px(260), Bottom: px(28)}),
		caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(20)}).Kids(
			caution.Button("Cancel").OnClick(v.closeDialog),
			caution.Button("Open on GitHub").Primary().OnClick(send),
		),
	)
	v.showDialog(caution.Dialog("Report a problem").CardSize(w, y+64).Kids(kids...))
	field.Focus()
}

var reportToolDef = map[string]any{"name": "report_problem", "description": "Open the Report a problem window in Switchboard, with what the user said happened filled in. The window shows the user the text, Switchboard's version and system, the last lines of its log and a screenshot of the window, and the user decides what to include and opens the GitHub issue themselves. Nothing is sent by this tool.",
	"inputSchema": obj(map[string]any{"what_happened": strProp("What went wrong in Switchboard, in the user's words, with any details they gave.")}, "what_happened")}

func (h *Hub) openReport(said string) error {
	opened := false
	h.each(func(v *View) {
		opened = true
		v.openReport(said)
	})
	if !opened {
		return fmt.Errorf("no Switchboard window is open")
	}
	return nil
}
