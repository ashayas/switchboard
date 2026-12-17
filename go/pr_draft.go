package main

import (
	"cmp"
	"context"
	"errors"
	"slices"
	"strings"
	"time"
)

var (
	draftLimit = 10 * time.Minute
	draftTick  = 500 * time.Millisecond
)

type prDraft struct{ commit, title, body string }

func draftNeeds(cli string, step finishStep) []string {
	switch {
	case step == stepCommitPush || cli == "local":
		return []string{"commit"}
	case step == stepCommit:
		return []string{"commit", "title", "body"}
	}
	return []string{"title", "body"}
}

func draftPrompt(cli, branch, base string, step finishStep) string {
	noun := map[string]string{"gh": "pull request", "glab": "merge request"}[cli]
	var task string
	switch {
	case step == stepCommitPush:
		task = "commit the uncommitted changes in this worktree on " + branch + " and push them to its open " + noun
	case cli == "local" && step == stepCommit:
		task = "commit the uncommitted changes in this worktree on " + branch + ", then squash merge " + branch + " into " + base + " as one commit with the same message"
	case cli == "local":
		task = "squash merge " + branch + " into " + base + " as one commit"
	case step == stepCommit:
		task = "commit the uncommitted changes in this worktree on " + branch + ", then open a " + noun + " from " + branch + " into " + base
	default:
		task = "open a " + noun + " from " + branch + " into " + base
	}
	needs := draftNeeds(cli, step)
	what := map[string]string{"commit": "the commit message", "title": "the " + noun + " title", "body": "the " + noun + " description"}
	var names []string
	for _, n := range needs {
		names = append(names, what[n])
	}
	var b strings.Builder
	b.WriteString("[switchboard] The user is about to " + task + ". Write " + andList(names) + " for it.\n\n")
	b.WriteString("Follow this repository's conventions: its CLAUDE.md and any rules under .claude, ")
	if slices.Contains(needs, "body") {
		b.WriteString("its " + noun + " template if it has one (such as .github/pull_request_template.md), the style of recently merged " + noun + "s (")
		if cli == "glab" {
			b.WriteString("glab mr list --merged --per-page 10")
		} else {
			b.WriteString("gh pr list --state merged --limit 10 --json title,body")
		}
		b.WriteString("), ")
	}
	b.WriteString("and the style of recent commits on the base branch. Describe the change itself. Do not mention cost, which agent wrote it, the prompts, or Switchboard. Do not commit, push or open anything yourself.\n\n")
	b.WriteString("End your reply with exactly these marker lines, each section's text under its marker:\n\n")
	for _, n := range needs {
		b.WriteString("<<<" + n + ">>>\n...\n")
	}
	b.WriteString("<<<end>>>")
	return b.String()
}

func parseDraft(text string, needs []string) (prDraft, error) {
	got := map[string][]string{}
	cur, done := "", false
	for _, line := range strings.Split(text, "\n") {
		t := strings.TrimSpace(line)
		if name, ok := strings.CutPrefix(t, "<<<"); ok {
			if name, ok := strings.CutSuffix(name, ">>>"); ok && (name == "end" || slices.Contains([]string{"commit", "title", "body"}, name)) {
				if name == "end" {
					done = cur != ""
					cur = ""
					continue
				}
				cur, done = name, false
				got[name] = nil
				continue
			}
		}
		if cur != "" {
			got[cur] = append(got[cur], line)
		}
	}
	section := func(n string) string { return strings.TrimSpace(strings.Join(got[n], "\n")) }
	d := prDraft{commit: section("commit"), title: section("title"), body: section("body")}
	if !done {
		return d, errors.New("The session's reply did not end with the <<<end>>> marker")
	}
	for _, n := range needs {
		if !d.has([]string{n}) {
			return d, errors.New("The session's reply has no " + n + " section")
		}
	}
	return d, nil
}

func (d prDraft) has(needs []string) bool {
	for _, n := range needs {
		if n == "commit" && strings.TrimSpace(d.commit) == "" || n == "title" && strings.TrimSpace(d.title) == "" {
			return false
		}
	}
	return true
}

type finishStatus struct {
	CLI   string
	Step  finishStep
	Busy  bool
	Sent  bool
	Draft *prDraft
	Err   string
	Rev   int
}

func (a *Agent) finishSnap() *finishStatus {
	if a.finish == nil {
		return nil
	}
	f := *a.finish
	return &f
}

func (a *Agent) editFinish(job *finishStatus, fn func(f *finishStatus)) bool {
	a.mu.Lock()
	if a.finish == nil || job != nil && a.finish != job {
		a.mu.Unlock()
		return false
	}
	fn(a.finish)
	a.finishRev++
	a.finish.Rev = a.finishRev
	if !a.finish.Busy && a.finish.Draft == nil && a.finish.Err == "" {
		a.finish = nil
	}
	a.mu.Unlock()
	a.changed()
	return true
}

func (a *Agent) finishFailed(cli string, err error) {
	a.mu.Lock()
	if a.finish == nil {
		a.finish = &finishStatus{CLI: cli}
	}
	a.mu.Unlock()
	a.editFinish(nil, func(f *finishStatus) { f.Err = err.Error() })
}

func (a *Agent) clearFinish() {
	a.mu.Lock()
	had := a.finish != nil
	if a.finishCancel != nil {
		a.finishCancel()
		a.finishCancel = nil
	}
	a.finish = nil
	a.mu.Unlock()
	if had {
		a.changed()
	}
}

func (h *Hub) prepareDraft(a *Agent, cli string, step finishStep, base string) {
	ctx, cancel := context.WithCancel(context.Background())
	job := &finishStatus{CLI: cli, Step: step, Busy: true}
	a.mu.Lock()
	if a.finishCancel != nil {
		a.finishCancel()
	}
	a.finishRev++
	job.Rev = a.finishRev
	a.finish, a.finishCancel = job, cancel
	branch := a.Meta.WorkBranch
	a.mu.Unlock()
	a.changed()
	needs := draftNeeds(cli, step)
	go func() {
		defer cancel()
		reply, err := h.askDraft(ctx, a, draftPrompt(cli, branch, base, step), func() {
			a.editFinish(job, func(f *finishStatus) { f.Sent = true })
		})
		var d prDraft
		if err == nil {
			d, err = parseDraft(reply, needs)
		}
		if err == nil {
			d = h.scripts.prDraft(a, d)
		}
		if errors.Is(err, context.Canceled) {
			return
		}
		a.editFinish(job, func(f *finishStatus) {
			f.Busy, f.Err = false, ""
			if err != nil {
				f.Err = err.Error()
				return
			}
			f.Draft = &d
		})
	}()
}

func (h *Hub) askDraft(ctx context.Context, a *Agent, prompt string, asked func()) (string, error) {
	tick := time.NewTicker(draftTick)
	defer tick.Stop()
	idle := func(s Snapshot) bool { return !s.State.busy() && s.State != NeedsYou }
	for !idle(a.Snapshot()) {
		select {
		case <-ctx.Done():
			return "", ctx.Err()
		case <-tick.C:
		}
	}
	from := len(a.Snapshot().Entries)
	a.SendFrom(prompt, "switchboard")
	asked()
	limit := time.NewTimer(draftLimit)
	defer limit.Stop()
	for {
		select {
		case <-ctx.Done():
			return "", ctx.Err()
		case <-limit.C:
			return "", errors.New("The session did not reply within 10 minutes")
		case <-tick.C:
		}
		s := a.Snapshot()
		if sentFrom(s.Entries, from, prompt) && idle(s) {
			return draftReply(s, from)
		}
	}
}

func draftReply(s Snapshot, from int) (string, error) {
	var reply []string
	for _, e := range s.Entries[from:] {
		switch e.Kind {
		case EntryAssistant:
			reply = append(reply, e.Text)
		case EntryError:
			return "", errors.New("The session stopped with an error before it finished the texts: " + oneLine(e.Text))
		}
	}
	switch s.State {
	case Failed:
		return "", errors.New(cmp.Or(s.Err, "The session failed before it replied"))
	case Interrupted:
		return "", errors.New("The session stopped before it finished the texts")
	}
	return strings.Join(reply, "\n"), nil
}
