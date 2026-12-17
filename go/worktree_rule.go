package main

import (
	"cmp"
	"fmt"
	"path/filepath"
	"slices"
	"strings"

	"switchboard/host"
)

const (
	worktreeWhenBusy = "whenBusy"
	worktreeAlways   = "always"
	worktreeNever    = "never"
)

var (
	worktreeRules      = []string{worktreeWhenBusy, worktreeAlways, worktreeNever}
	worktreeRuleLabels = []string{"When another session is in the repo", "Always", "Never"}
)

func worktreeRuleLabel(rule string) string {
	return strings.ToLower(worktreeRuleLabels[indexOf(worktreeRules, rule)])
}

func (s Settings) worktreeRule() string {
	if slices.Contains(worktreeRules, s.Worktrees) {
		return s.Worktrees
	}
	return worktreeWhenBusy
}

func (h *Hub) repoWorktreeRule(on, root string) (string, error) {
	p, err := readPolicy(on, root)
	if err != nil {
		return "", err
	}
	if use := p.Worktree.Use; use != "" && !slices.Contains(worktreeRules, use) {
		return "", fmt.Errorf("worktree.use in %s is %q; it must be %s", filepath.Join(root, policyFile), use, strings.Join(worktreeRules, ", "))
	}
	return p.Worktree.Use, nil
}

func (h *Hub) wantsWorktree(on, dir string) (bool, error) {
	root := repoRoot(on, dir)
	if root == "" {
		return false, nil
	}
	repo, err := h.repoWorktreeRule(on, root)
	switch cmp.Or(repo, h.Settings().worktreeRule()) {
	case worktreeAlways:
		return true, err
	case worktreeNever:
		return false, err
	}
	return h.RepoBusy(on, dir), err
}

func (h *Hub) worktreeNote() string {
	note := "New sessions use a worktree: " + worktreeRuleLabel(h.Settings().worktreeRule())
	var repos []repoAt
	for _, a := range append(h.Agents(), h.Archived()...) {
		m := a.Snapshot().Meta
		r := repoAt{m.Host, m.Repo}
		if m.Repo == "" || slices.Contains(repos, r) || m.Host != "" && hostState(m.Host) != host.Connected {
			continue
		}
		repos = append(repos, r)
		rule, err := h.repoWorktreeRule(r.on, r.root)
		if err != nil || rule == "" {
			continue
		}
		where := r.root
		if r.on != "" {
			where += " on " + r.on
		}
		note += "; " + worktreeRuleLabel(rule) + " in " + where
	}
	return note + "."
}
