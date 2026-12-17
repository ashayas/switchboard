package main

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"strconv"
	"strings"
	"time"

	caution "github.com/nullentropy/caution"

	"switchboard/host"
)

const finishTimeout = 2 * time.Minute

func (h *Hub) finishCLI(m Meta) string {
	if !h.Settings().Finish || m.Worktree == "" || m.WorkBranch == "" || m.Repo == "" || m.Cloud != nil {
		return ""
	}
	url, _ := metaOps(m).Git(m.Repo, nil, "remote", "get-url", "origin")
	cli := forgeCLI(url)
	if cli == "" {
		return "local"
	}
	if p, err := whichOn(m.Host, nil, cli); err != nil || p == "" {
		return ""
	}
	return cli
}

func forgeCLI(url string) string {
	switch {
	case strings.Contains(url, "github.com"):
		return "gh"
	case strings.Contains(url, "gitlab"):
		return "glab"
	}
	return ""
}

func (h *Hub) forge(m Meta, stdin string, argv ...string) (string, error) {
	ctx, cancel := context.WithTimeout(context.Background(), finishTimeout)
	defer cancel()
	r, err := hosts.get(m.Host).Run(ctx, host.Cmd{Argv: argv, Dir: worktreeTop(m), Stdin: []byte(stdin), Timeout: finishTimeout})
	if err != nil {
		return "", err
	}
	if r.Code != 0 {
		return string(r.Out), errors.New(cmp.Or(strings.TrimSpace(string(r.Err)), fmt.Sprintf("%s exited with status %d", argv[0], r.Code)))
	}
	return string(r.Out), nil
}

func baseBranch(m Meta) string {
	return strings.TrimPrefix(metaOps(m).UpstreamRef(m.Repo), "refs/remotes/origin/")
}

type prInfo struct {
	url, state string
	checks     []prCheck
	checksErr  string
}

type prCheck struct{ name, result string }

// nil with no error means the branch has no pull request yet
func (h *Hub) readPR(m Meta, cli string) (*prInfo, error) {
	b := m.WorkBranch
	if cli == "glab" {
		out, err := h.forge(m, "", "glab", "mr", "view", b, "--output", "json")
		if err != nil {
			if strings.Contains(err.Error(), "no open merge request") || strings.Contains(err.Error(), "not found") {
				return nil, nil
			}
			return nil, err
		}
		var v struct {
			URL   string `json:"web_url"`
			State string `json:"state"`
		}
		if err := json.Unmarshal([]byte(out), &v); err != nil {
			return nil, err
		}
		p := &prInfo{url: v.URL, state: v.State}
		if text, err := h.forge(m, "", "glab", "ci", "status", "--branch", b); err == nil {
			p.checksErr = strings.TrimSpace(text)
		} else {
			p.checksErr = err.Error()
		}
		return p, nil
	}
	out, err := h.forge(m, "", "gh", "pr", "view", b, "--json", "url,state")
	if err != nil {
		if strings.Contains(err.Error(), "no pull requests found") {
			return nil, nil
		}
		return nil, err
	}
	var v struct{ URL, State string }
	if err := json.Unmarshal([]byte(out), &v); err != nil {
		return nil, err
	}
	p := &prInfo{url: v.URL, state: strings.ToLower(v.State)}
	// gh exits non-zero while checks are pending or failing, so read the output either way
	out, err = h.forge(m, "", "gh", "pr", "checks", b, "--json", "name,bucket")
	var list []struct{ Name, Bucket string }
	if json.Unmarshal([]byte(out), &list) == nil && len(list) > 0 {
		for _, c := range list {
			p.checks = append(p.checks, prCheck{c.Name, c.Bucket})
		}
	} else if err != nil {
		p.checksErr = err.Error()
	}
	return p, nil
}

func (h *Hub) openPR(m Meta, cli string, d prDraft) error {
	if err := pushBranch(m); err != nil {
		return err
	}
	base := baseBranch(m)
	if cli == "glab" {
		argv := []string{"glab", "mr", "create", "--source-branch", m.WorkBranch, "--title", d.title, "--description", d.body, "--yes"}
		if base != "" {
			argv = append(argv, "--target-branch", base)
		}
		_, err := h.forge(m, "", argv...)
		return err
	}
	argv := []string{"gh", "pr", "create", "--head", m.WorkBranch, "--title", d.title, "--body-file", "-"}
	if base != "" {
		argv = append(argv, "--base", base)
	}
	_, err := h.forge(m, d.body, argv...)
	return err
}

func pushBranch(m Meta) error {
	_, err := metaOps(m).Git(worktreeTop(m), []string{"GIT_TERMINAL_PROMPT=0"}, "push", "-u", "origin", m.WorkBranch)
	return err
}

type branchState struct {
	dirty []string
	ahead int
	base  string
}

func readBranch(m Meta, cli string) (branchState, error) {
	ops := metaOps(m)
	top := worktreeTop(m)
	var st branchState
	tracked, err := ops.Git(top, nil, "diff", "--name-only", "HEAD")
	if err != nil {
		return st, err
	}
	untracked, err := ops.Git(top, nil, "ls-files", "--others", "--exclude-standard")
	if err != nil {
		return st, err
	}
	st.dirty = slices.Compact(slices.Sorted(slices.Values(slices.DeleteFunc(slices.Concat(strings.Split(tracked, "\n"), strings.Split(untracked, "\n")), func(s string) bool { return s == "" }))))
	ref := "HEAD"
	st.base = "the branch checked out in " + shortPathOn(m.Host, m.Repo)
	if cli != "local" {
		b := baseBranch(m)
		if b == "" {
			st.ahead = -1
			return st, nil
		}
		ref, st.base = "origin/"+b, "origin/"+b
	}
	n, err := ops.Git(m.Repo, nil, "rev-list", "--count", ref+".."+m.WorkBranch)
	if err != nil {
		return st, err
	}
	st.ahead, err = strconv.Atoi(n)
	return st, err
}

func commitWork(m Meta, msg string) error {
	ops := metaOps(m)
	top := worktreeTop(m)
	if b, _ := ops.Git(top, nil, "symbolic-ref", "--short", "HEAD"); b != m.WorkBranch {
		return errors.New("The worktree is on " + cmp.Or(b, "a detached HEAD") + ", not " + m.WorkBranch + ". Switch it back first")
	}
	if _, err := ops.Git(top, nil, "add", "-A"); err != nil {
		return err
	}
	_, err := ops.Git(top, nil, "commit", "-m", cmp.Or(strings.TrimSpace(msg), m.Title))
	return err
}

type finishStep int

const (
	stepEmpty finishStep = iota
	stepOpen
	stepCommit
	stepShow
	stepCommitPush
)

func nextStep(dirty, ahead int, prState string) finishStep {
	switch {
	case prState != "" && dirty > 0 && (prState == "open" || prState == "opened"):
		return stepCommitPush
	case prState != "":
		return stepShow
	case dirty > 0:
		return stepCommit
	case ahead == 0:
		return stepEmpty
	}
	return stepOpen
}

func (h *Hub) mergePR(m Meta, cli string) error {
	if cli == "glab" {
		_, err := h.forge(m, "", "glab", "mr", "merge", m.WorkBranch, "--squash", "--yes")
		return err
	}
	_, err := h.forge(m, "", "gh", "pr", "merge", m.WorkBranch, "--squash")
	return err
}

func (h *Hub) mergeLocal(m Meta, msg string) error {
	ops := metaOps(m)
	if st, err := ops.Git(m.Repo, nil, "status", "--porcelain", "--untracked-files=no"); err != nil {
		return err
	} else if st != "" {
		return errors.New(shortPathOn(m.Host, m.Repo) + " has uncommitted changes. Commit or stash them first")
	}
	if left, err := worktreeLeftovers(m); err == nil && strings.Contains(left, "uncommitted") {
		return errors.New("The worktree has uncommitted changes. Commit them first")
	}
	if c, err := mergeConflicts(m); err != nil {
		return err
	} else if len(c) > 0 {
		return errors.New("Merging would conflict in " + nameSome(c, 5) + ". Rebase the branch first")
	}
	if _, err := ops.Git(m.Repo, nil, "merge", "--squash", m.WorkBranch); err != nil {
		_, _ = ops.Git(m.Repo, nil, "reset", "--merge")
		return err
	}
	if _, err := ops.Git(m.Repo, nil, "commit", "--no-edit", "-m", cmp.Or(strings.TrimSpace(msg), m.Title)); err != nil {
		_, _ = ops.Git(m.Repo, nil, "reset", "--merge")
		return err
	}
	return nil
}

var finishLabels = map[string]string{"gh": "Pull request", "glab": "Merge request", "local": "Merge"}

func (v *View) finishMenu(a *Agent) []caution.ContextItem {
	m := a.Snapshot().Meta
	switch cli := v.hub.finishCLI(m); cli {
	case "":
		return nil
	case "local":
		return []caution.ContextItem{{Title: "Squash merge into " + shortPathOn(m.Host, m.Repo) + "…", OnPick: func() { v.openPRDialog(a, cli) }}}
	default:
		return []caution.ContextItem{{Title: finishLabels[cli] + "…", OnPick: func() { v.openPRDialog(a, cli) }}}
	}
}

func (f *focusView) loadFinish() {
	if f.v.s == nil || f.archived || f.a == f.v.hub.Dispatcher {
		return
	}
	m := f.a.Snapshot().Meta
	go func() {
		cli := f.v.hub.finishCLI(m)
		f.v.s.Update(func() { f.showFinish(cli) })
	}()
}

func (f *focusView) showFinish(cli string) {
	if f.v.focus != f || cli == f.finishCLI {
		return
	}
	f.finishCLI = cli
	f.finish.Clear()
	label := finishLabels[cli]
	if label == "" {
		f.finish.W(0)
		f.fitHead()
		return
	}
	glyph, tip := icSend, "Open a "+strings.ToLower(label)+" for "+f.a.Snapshot().Meta.WorkBranch
	if cli == "local" {
		glyph, tip = icLayers, "Squash merge this session's branch into "+shortPathOn(f.a.Snapshot().Meta.Host, f.a.Snapshot().Meta.Repo)
	}
	f.finish.W(labelW(label, 12, 550)+37).Kids(
		caution.HStack().Gap(6).Align("center").Anchor(caution.A{Left: px(9), CenterY: px(0)}).Kids(
			icon(glyph, 13, "$inkDim"),
			caution.Label(label).FontSize(12).Weight(550).Color("$inkDim"),
		),
		caution.Glass().HoverFill("$hover").Anchor(fill()).Tip(tip).
			OnPick(func(_, _ float64, _ *caution.Node) { f.v.openPRDialog(f.a, cli) }),
	)
	f.fitHead()
}

var finishNouns = map[string]string{"gh": "pull request", "glab": "merge request", "local": "squash merge"}

func finishTitle(cli string) string {
	n := finishNouns[cli]
	return strings.ToUpper(n[:1]) + n[1:]
}

type prDialog struct {
	a    *Agent
	d    *caution.Node
	sync func()
}

func (v *View) finishChanged(a *Agent, s Snapshot) {
	if p := v.prOpen; p != nil && p.a == a && v.dialog == p.d {
		p.sync()
		return
	}
	f := s.Finish
	if f == nil || f.Draft == nil || f.Err != "" || v.prSeen[a] == f.Draft {
		return
	}
	v.markSeen(a, f.Draft)
	if v.dialog == nil {
		v.openPRDialog(a, f.CLI)
	}
}

func (v *View) markSeen(a *Agent, d *prDraft) {
	if v.prSeen == nil {
		v.prSeen = map[*Agent]*prDraft{}
	}
	v.prSeen[a] = d
}

func (v *View) openPRDialog(a *Agent, cli string) {
	m := a.Snapshot().Meta
	noun := finishNouns[cli]
	body := caution.VStack().Gap(6).Align("stretch").Anchor(caution.A{Left: px(20), Right: px(20), Top: px(16)})
	buttons := caution.HStack().Gap(8).Anchor(caution.A{Right: px(20), Bottom: px(20)})
	d := caution.Dialog(finishTitle(cli)+" for "+m.WorkBranch).CardSize(640, 300).Kids(body, buttons)
	lines, extra := 0, 0.0
	fit := func() { d.CardSize(640, max(180, 110+float64(lines)*20+extra)) }
	line := func(text, color string) {
		body.Add(caution.Label(text).FontSize(13).Color(color).Wrap())
		lines += 1 + len(text)/88
		fit()
	}
	field := func(label string, n *caution.Node, h float64, keep *string) {
		body.Add(caution.Label(label).FontSize(12).Weight(550).Color("$inkDim"))
		body.Add(n.OnInput(func(s string) { *keep = s }))
		extra += 26 + h
		fit()
	}
	reset := func() {
		lines, extra = 0, 0
		body.Clear()
		buttons.Clear()
	}
	closeDialog := func() {
		a.editFinish(nil, func(f *finishStatus) { f.Err = "" })
		v.closeDialog()
	}
	var load, finished func()
	if cli == "local" {
		finished = func() {
			v.closeDialog()
			v.hub.refreshChanges(a)
		}
	}
	var (
		p       *prInfo
		st      branchState
		step    finishStep
		job     *finishStatus
		dr      *prDraft
		use     prDraft
		drafted bool
		render  func()
		ask     func()
	)
	act := func(label string, primary bool, fn func() error) *caution.Node {
		b := caution.Button(label)
		if primary {
			b.Primary()
		}
		return b.OnClick(func() {
			if dr != nil {
				use = *dr
			}
			drafted = false
			a.editFinish(nil, func(f *finishStatus) { f.Err = "" })
			reset()
			line(label+"…", "$inkDim")
			go func() {
				err := fn()
				if err != nil {
					a.finishFailed(cli, err)
				} else {
					a.clearFinish()
				}
				v.s.Update(func() {
					if v.dialog != d {
						return
					}
					if err != nil {
						reset()
						line(err.Error(), "$stFail")
						buttons.Kids(caution.Button("Close").OnClick(closeDialog), caution.Button("Try again").OnClick(load))
						return
					}
					if finished == nil {
						load()
						return
					}
					finished()
				})
			}()
		})
	}
	sync := func() {
		if !drafted {
			return
		}
		f := a.Snapshot().Finish
		if f != nil && f.Draft != nil {
			v.markSeen(a, f.Draft)
		}
		if f == nil && job == nil || f != nil && job != nil && f.Rev == job.Rev {
			return
		}
		if f == nil || job == nil || f.Draft != job.Draft {
			dr = nil
			if f != nil && f.Draft != nil {
				c := *f.Draft
				dr = &c
			}
		}
		job = f
		render()
	}
	ask = func() {
		v.hub.prepareDraft(a, cli, step, st.base)
		sync()
	}
	render = func() {
		reset()
		buttons.Add(caution.Button("Close").OnClick(closeDialog))
		if p != nil {
			line(p.url, "$ink")
			line("State: "+p.state, "$inkDim")
			if p.state == "merged" {
				line("Once the session finishes, Clean up can remove it with its worktree and branch.", "$inkDim")
			}
			if len(p.checks) == 0 && p.checksErr != "" {
				line(clip(p.checksErr, 400), "$inkDim")
			}
			for _, c := range p.checks {
				color := map[string]string{"pass": "$stReady", "fail": "$stFail", "cancel": "$stFail", "pending": "$stNeed"}[c.result]
				line(c.name+": "+c.result, cmp.Or(color, "$inkDim"))
			}
		}
		switch step {
		case stepEmpty:
			line(m.WorkBranch+" has no commits ahead of "+st.base+" and no uncommitted changes, so there is nothing to "+map[bool]string{true: "merge", false: "open a " + noun + " for"}[cli == "local"]+".", "$inkDim")
		case stepOpen, stepCommit, stepCommitPush:
			if len(st.dirty) > 0 {
				line(plural(len(st.dirty), "uncommitted change")+" in the worktree:", "$ink")
				for _, f := range st.dirty[:min(len(st.dirty), 8)] {
					line(f, "$inkDim")
				}
				if len(st.dirty) > 8 {
					line(fmt.Sprintf("and %d more", len(st.dirty)-8), "$inkDim")
				}
			} else if cli == "local" {
				line("Commits every change on "+m.WorkBranch+" as one commit on the branch checked out in "+shortPathOn(m.Host, m.Repo)+".", "$inkDim")
			} else {
				line(m.WorkBranch+" has no open "+noun+". Opening one pushes the branch.", "$inkDim")
			}
			if job != nil && job.Err != "" {
				line(job.Err, "$stFail")
			}
			switch {
			case dr == nil && (job == nil || !job.Busy):
				buttons.Add(caution.Button("Ask again").OnClick(ask))
			case dr == nil && job.Sent:
				line("Asking the session to write the texts. If it asks for permission, answer it in the session.", "$inkDim")
			case dr == nil:
				line("The session is in a turn. Switchboard asks it to write the texts when the turn ends.", "$inkDim")
			default:
				needs := draftNeeds(cli, step)
				if slices.Contains(needs, "commit") {
					field("Commit message", caution.Textarea(dr.commit).Rows(3), 66, &dr.commit)
				}
				if slices.Contains(needs, "title") {
					field(finishTitle(cli)+" title", caution.TextField(dr.title), 30, &dr.title)
				}
				if slices.Contains(needs, "body") {
					field("Description", caution.Textarea(dr.body).Rows(10), 200, &dr.body)
				}
				label := map[string]string{"gh": "Open pull request", "glab": "Open merge request", "local": "Squash merge"}[cli]
				then := func() error {
					if cli == "local" {
						return v.hub.mergeLocal(m, use.commit)
					}
					return v.hub.openPR(m, cli, prDraft{title: strings.TrimSpace(use.title), body: use.body})
				}
				if step == stepCommitPush {
					label, then = "Push", func() error { return pushBranch(m) }
				}
				if step != stepOpen {
					label = "Commit and " + strings.ToLower(label[:1]) + label[1:]
				}
				buttons.Add(caution.Button("Ask again").OnClick(ask))
				buttons.Add(act(label, true, func() error {
					name := map[string]string{"local": "merge"}[cli]
					if step == stepCommitPush {
						name = "push"
					} else if name == "" {
						name = "open-pr"
					}
					if step != stepOpen {
						if err := v.hub.scripts.finishCheck(a, "commit", st.dirty); err != nil {
							return err
						}
					}
					if err := v.hub.scripts.finishCheck(a, name, st.dirty); err != nil {
						return err
					}
					if step != stepOpen {
						if err := commitWork(m, use.commit); err != nil {
							return err
						}
					}
					return then()
				}))
			}
		}
		if p != nil {
			buttons.Add(caution.Button("Open in browser").OnClick(func() { openURL(p.url) }))
			buttons.Add(caution.Button("Refresh").OnClick(load))
			if p.state == "open" || p.state == "opened" {
				buttons.Add(act("Squash and merge", step != stepCommitPush, func() error {
					if err := v.hub.scripts.finishCheck(a, "merge", st.dirty); err != nil {
						return err
					}
					return v.hub.mergePR(m, cli)
				}))
			}
		}
	}
	load = func() {
		drafted = false
		reset()
		line("Reading "+m.WorkBranch+"…", "$inkDim")
		go func() {
			var pr *prInfo
			var err error
			if cli != "local" {
				pr, err = v.hub.readPR(m, cli)
			}
			b, berr := readBranch(m, cli)
			err = cmp.Or(err, berr)
			if err != nil {
				a.finishFailed(cli, err)
			}
			v.s.Update(func() {
				if v.dialog != d {
					return
				}
				if err != nil {
					reset()
					line(err.Error(), "$stFail")
					buttons.Kids(caution.Button("Close").OnClick(closeDialog), caution.Button("Try again").OnClick(load))
					return
				}
				p, st = pr, b
				state := ""
				if p != nil {
					state = p.state
				}
				step = nextStep(len(st.dirty), st.ahead, state)
				if step == stepEmpty || step == stepShow {
					a.clearFinish()
					render()
					return
				}
				drafted, job, dr = true, nil, nil
				f := a.Snapshot().Finish
				if f != nil && f.CLI == cli && (f.Draft != nil && f.Draft.has(draftNeeds(cli, step)) || f.Busy && f.Step == step) {
					sync()
					return
				}
				ask()
			})
		}()
	}
	v.prOpen = &prDialog{a: a, d: d, sync: sync}
	v.showDialog(d)
	load()
}
