package main

import (
	"cmp"
	"context"
	"fmt"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"time"
)

func runAsMessage(operator, source, text string) string {
	tag := "[run as " + operator + "]"
	if source != "" {
		tag = fmt.Sprintf("[run as %s, hand off from %s]", operator, source)
	}
	return strings.TrimSpace(tag + " " + text)
}

const (
	handoffReplyBudget = 20000
	handoffTrimmed     = 600
)

var replyFailed = regexp.MustCompile(`(?i)^\s*(api error|claude ai usage limit reached|credit balance is too low)`)

func failedReply(text string) bool {
	return limitHit.MatchString(text) || replyFailed.MatchString(text)
}

func stillWorking(st State) bool {
	return !slices.Contains([]State{Ended, Done, Failed, Interrupted}, st)
}

func (m *mcpServer) handOff(src *Agent, args map[string]any) error {
	s := src.Snapshot()
	str := func(k string) string { v, _ := args[k].(string); return strings.TrimSpace(v) }
	sameFolder := str("folder") == ""
	if sameFolder {
		args["folder"] = s.Meta.Cwd
		if str("host") == "" {
			args["host"] = cmp.Or(s.Meta.Host, hostLabel(""))
		}
	} else {
		sameFolder = filepath.Clean(str("folder")) == filepath.Clean(s.Meta.Cwd)
	}
	working := stillWorking(s.State)
	branch := cmp.Or(s.Branch, s.Meta.WorkBranch)
	split := false
	if _, given := args["worktree"]; sameFolder && !given && s.Meta.Cloud == nil {
		switch {
		case !working:
			args["worktree"] = false
		case branch != "":
			args["worktree"] = true
			if str("base") == "" {
				args["base"] = branch
			}
			split = str("base") == branch
		}
	}
	transcript := ""
	if _, ok := src.drv.(claudeDriver); ok && s.Meta.Cloud == nil {
		ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
		transcript = claudeTranscriptFile(ctx, m.hub, s.Meta)
		cancel()
	}
	args["prompt"] = handoffBrief(s, m.hub.work(src), str("prompt"), split, transcript)
	return nil
}

func handoffBrief(s Snapshot, w sessionWork, instruction string, split bool, transcript string) string {
	var b strings.Builder
	fmt.Fprintf(&b, "You are taking over work from another Switchboard session, %q (%s). That session is left as it is, so do not expect it to change or answer.\n", s.Meta.Title, s.Meta.ID)
	line := func(k, v string) {
		if v != "" {
			fmt.Fprintf(&b, "\n%s: %s", k, v)
		}
	}
	line("Goal", s.Meta.Goal)
	folder := s.Meta.Cwd
	if s.Meta.Host != "" {
		folder += " on " + s.Meta.Host
	}
	line("Folder", folder)
	line("Branch", cmp.Or(s.Branch, s.Meta.WorkBranch))
	if split {
		fmt.Fprintf(&b, "\nIt was still working when this was handed off, so you have your own worktree branched from %s. Its uncommitted changes and anything it does from now on are not in your copy.", cmp.Or(s.Branch, s.Meta.WorkBranch))
	}
	block := func(k, v string) {
		if v = strings.TrimSpace(v); v != "" {
			fmt.Fprintf(&b, "\n\n%s:\n%s", k, v)
		}
	}
	turns := handoffTurns(s)
	trimmed := trimReplies(turns)
	for i, t := range turns {
		last := i == len(turns)-1
		switch {
		case i == 0 && last:
			block("Its first prompt, which is also its last user message", t.user)
		case i == 0:
			block("Its first prompt", t.user)
		case last:
			block("Its last user message", t.user)
		default:
			block("Then the user wrote", t.user)
		}
		block("Its reply", t.reply)
		if last {
			b.WriteString("\n\n" + lastTurnStatus(t, stillWorking(s.State)))
		}
	}
	if trimmed {
		b.WriteString("\n\nOlder replies are shortened, ending in [shortened].")
	}
	if transcript != "" {
		fmt.Fprintf(&b, "\n\nIts full transcript, with every tool call and result, is %s. Read it for anything this brief leaves out.", transcript)
	}
	switch {
	case w.Err != "":
		fmt.Fprintf(&b, "\n\nWhat it changed is unknown: %s", w.Err)
	case len(w.Files) == 0:
		b.WriteString("\n\nIt edited no files.")
	default:
		b.WriteString("\n\nWhat it changed:")
		for _, f := range w.Files {
			fmt.Fprintf(&b, "\n- %s %s", f.Status, f.Path)
		}
	}
	if w.Merged && len(w.Files) > 0 {
		b.WriteString("\nIts branch is merged.")
	}
	if w.Left != "" {
		fmt.Fprintf(&b, "\nLeft in its worktree: %s", w.Left)
	}
	if len(w.Conflicts) > 0 {
		fmt.Fprintf(&b, "\nOther sessions also touched: %s", strings.Join(w.Conflicts, ", "))
	}
	if instruction == "" {
		instruction = "Carry on from where it stopped."
	}
	block("The user's instruction", clipRunes(instruction, 4000))
	return b.String()
}

func openingPrompt(s Snapshot) string {
	for _, e := range s.Entries {
		if e.Kind == EntryUser {
			return userLine(e)
		}
	}
	return s.Meta.Brief
}

type handoffTurn struct {
	user, reply, err string
	replies          []string
}

func handoffTurns(s Snapshot) []*handoffTurn {
	var turns []*handoffTurn
	var t *handoffTurn
	skip := false
	for _, e := range s.Entries {
		if e.Kind == EntryUser {
			if skip = strings.HasPrefix(e.Text, reflectLead); !skip {
				t = &handoffTurn{user: userLine(e)}
				turns = append(turns, t)
			}
			continue
		}
		if skip || e.Kind != EntryAssistant && e.Kind != EntryError {
			continue
		}
		if t == nil {
			t = &handoffTurn{user: s.Meta.Brief}
			turns = append(turns, t)
		}
		text := strings.TrimSpace(e.Text)
		switch {
		case text == "":
		case e.Kind == EntryError || failedReply(text):
			t.err = text
		default:
			t.replies = append(t.replies, text)
			t.err = ""
		}
	}
	if len(turns) == 0 && strings.TrimSpace(s.Meta.Brief) != "" {
		turns = append(turns, &handoffTurn{user: s.Meta.Brief})
	}
	return turns
}

func trimReplies(turns []*handoffTurn) bool {
	left, trimmed := handoffReplyBudget, false
	for i := len(turns) - 1; i >= 0; i-- {
		t := turns[i]
		t.reply = strings.Join(t.replies, "\n\n")
		n := len([]rune(t.reply))
		switch {
		case n <= left:
			left -= n
		case i == len(turns)-1:
			t.reply = clipRunes(t.reply, left) + " [shortened]"
			left, trimmed = 0, true
		default:
			left = 0
			if n > handoffTrimmed {
				t.reply = string([]rune(t.reply)[:handoffTrimmed]) + "... [shortened]"
				trimmed = true
			}
		}
	}
	return trimmed
}

func lastTurnStatus(t *handoffTurn, working bool) string {
	switch {
	case t.err != "":
		return "It stopped on an error before finishing its answer to that message: " + clipRunes(oneLine(t.err), 300)
	case working && t.reply == "":
		return "It had not answered that message yet and was still working on it when this was handed off."
	case working:
		return "It was still working on that message when this was handed off, so its reply may be incomplete."
	case t.reply == "":
		return "It did not answer that message."
	}
	return "It answered it."
}
