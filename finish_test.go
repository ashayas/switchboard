package main

import (
	"strings"
	"testing"
)

func TestNextStep(t *testing.T) {
	for _, c := range []struct {
		dirty, ahead int
		pr           string
		want         finishStep
	}{
		{0, 0, "", stepEmpty},
		{0, 2, "", stepOpen},
		{0, -1, "", stepOpen},
		{3, 0, "", stepCommit},
		{3, 2, "", stepCommit},
		{0, 2, "open", stepShow},
		{1, 2, "open", stepCommitPush},
		{1, 2, "opened", stepCommitPush},
		{1, 2, "merged", stepShow},
		{0, 0, "closed", stepShow},
	} {
		if got := nextStep(c.dirty, c.ahead, c.pr); got != c.want {
			t.Errorf("nextStep(%d, %d, %q) = %d, want %d", c.dirty, c.ahead, c.pr, got, c.want)
		}
	}
}

func TestParseDraft(t *testing.T) {
	all := []string{"commit", "title", "body"}
	reply := "I read CLAUDE.md and the template.\n\n```\n<<<commit>>>\nFix login redirect\n\nKeeps the return URL.\n<<<title>>>\n  Fix login redirect  \n<<<body>>>\n## Summary\n\nKeeps the <<<return>>> URL.\n<<<end>>>\n```\n"
	d, err := parseDraft(reply, all)
	if err != nil {
		t.Fatal(err)
	}
	if d.commit != "Fix login redirect\n\nKeeps the return URL." || d.title != "Fix login redirect" || d.body != "## Summary\n\nKeeps the <<<return>>> URL." {
		t.Fatalf("got %+v", d)
	}
	d, err = parseDraft("<<<title>>>\nfirst\n<<<end>>>\n<<<title>>>\nsecond\n<<<body>>>\n<<<end>>>", []string{"title", "body"})
	if err != nil || d.title != "second" || d.body != "" {
		t.Fatalf("later block: %+v %v", d, err)
	}
	for _, bad := range []string{
		"Sure, here it is.",
		"<<<commit>>>\nFix\n<<<title>>>\nFix\n<<<body>>>\ncut off",
		"<<<commit>>>\n\n<<<end>>>",
	} {
		if _, err := parseDraft(bad, []string{"commit"}); err == nil {
			t.Errorf("parseDraft(%q) passed", bad)
		}
	}
}

const proseReply = "Don't commit the whole working tree. It holds 166 files:\n\n- **`apps.templ`:** a `style=\"flex-wrap: nowrap;\"` edit.\n- **165 `_templ.go` files:** regenerated.\n\nStage these:\n\n- `backend/magrathea/cmd/devapp`\n\n<<<commit>>>\nRuns the local app under devapp\n\ndev.sh starts devapp on the app's port.\n<<<title>>>\nRuns the local app with Claude Code in a panel\n<<<body>>>\nNo ticket.\n\n- **The panel:** toggled with Ctrl+`. It runs `claude` in a pty.\n\n```sh\nbash dev.sh\n```\n<<<end>>>"

func TestParseProse(t *testing.T) {
	d, err := parseDraft(proseReply, []string{"commit", "title", "body"})
	if err != nil {
		t.Fatal(err)
	}
	if d.commit != "Runs the local app under devapp\n\ndev.sh starts devapp on the app's port." || d.title != "Runs the local app with Claude Code in a panel" ||
		d.body != "No ticket.\n\n- **The panel:** toggled with Ctrl+`. It runs `claude` in a pty.\n\n```sh\nbash dev.sh\n```" {
		t.Fatalf("got %+v", d)
	}
}

func TestDraftReply(t *testing.T) {
	cut, _, _ := strings.Cut(proseReply, "\n- **The panel")
	es := []Entry{{Kind: EntryUser, Text: "earlier"}, {Kind: EntryUser, Text: "ask"}, {Kind: EntryAssistant, Text: cut}}
	if _, err := draftReply(Snapshot{State: Done, Entries: append(es, Entry{Kind: EntryError, Text: "error_during_execution"})}, 1); err == nil {
		t.Error("error entry passed")
	}
	if _, err := draftReply(Snapshot{State: Interrupted, Entries: es}, 1); err == nil {
		t.Error("interrupted passed")
	}
	reply, err := draftReply(Snapshot{State: Done, Entries: es}, 1)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := parseDraft(reply, []string{"commit", "title", "body"}); err == nil {
		t.Error("cut reply parsed")
	}
}

func TestFinishTile(t *testing.T) {
	for _, c := range []struct {
		f     finishStatus
		want  string
		color string
	}{
		{finishStatus{CLI: "gh", Busy: true}, "Preparing the pull request", ""},
		{finishStatus{CLI: "gh", Err: "The session stopped"}, "Pull request failed: The session stopped", "$stFail"},
		{finishStatus{CLI: "gh", Draft: &prDraft{}}, "Pull request is ready to review", "$stReady"},
	} {
		text, color := statusLine(Snapshot{State: Done, Finish: &c.f})
		if !strings.HasPrefix(text, c.want) || c.color != "" && color != c.color {
			t.Errorf("%+v: %q %s", c.f, text, color)
		}
	}
}
