package main

import (
	"cmp"
	"context"
	"fmt"
	"slices"
	"strings"
)

var modeRank = map[string]int{"plan": 0, "default": 1, "acceptEdits": 2, "auto": 3, "bypassPermissions": 4}

var dispatcherModes = []string{"default", "acceptEdits", "auto", "plan"}

func checkDispatcherMode(mode string) error {
	switch {
	case mode == "bypassPermissions":
		return fmt.Errorf("the dispatcher cannot start a session with bypassPermissions; ask the user to start it themselves")
	case mode != "" && !slices.Contains(dispatcherModes, mode):
		return fmt.Errorf("unknown permission_mode %q; use default, acceptEdits, auto or plan, or leave it out for the user's default", mode)
	}
	return nil
}

type HostFolder struct {
	Host string `json:"host,omitempty"`
	Dir  string `json:"dir"`
}

func (h *Hub) rememberFolder(on, dir string) {
	f := HostFolder{on, cmp.Or(repoRoot(on, dir), dir)}
	h.UpdateSettings(func(s *Settings) {
		if !slices.Contains(s.ApprovedFolders, f) {
			s.ApprovedFolders = append(s.ApprovedFolders, f)
		}
	})
}

func (h *Hub) knownFolder(on, dir string) bool {
	var roots []string
	if on == "" {
		roots = append(roots, h.Settings().LastCwd)
	} else if c, ok := h.Settings().host(on); ok {
		for _, r := range c.Repos {
			if r.Remote != "" {
				roots = append(roots, remoteHome(on, r.Remote))
			}
		}
		roots = append(roots, c.Recent...)
	}
	for _, f := range h.Settings().ApprovedFolders {
		if f.Host == on {
			roots = append(roots, f.Dir)
		}
	}
	for _, a := range append(h.Agents(), h.Archived()...) {
		if m := a.Snapshot().Meta; m.Host == on {
			roots = append(roots, m.Cwd, m.Repo, m.Worktree)
		}
	}
	if on != "" {
		real, ok := hostReal(on, dir)
		if !ok {
			return false
		}
		return slices.ContainsFunc(roots, func(r string) bool {
			if r == "" {
				return false
			}
			rr, ok := hostReal(on, r)
			return ok && withinOn(on, rr, real)
		})
	}
	return slices.ContainsFunc(roots, func(r string) bool { return r != "" && within(r, dir) })
}

func (h *Hub) startReasons(on, dir, mode, granted string) []string {
	var why []string
	def := cmp.Or(h.Settings().Mode, "default")
	allowed, what := def, "your default mode, "+def
	if modeRank[granted] > modeRank[def] {
		allowed, what = granted, "the operator's agency, "+granted
	}
	if modeRank[mode] > modeRank[allowed] || mode == "bypassPermissions" {
		why = append(why, fmt.Sprintf("%s is above %s", mode, what))
	}
	if c, ok := h.Settings().host(on); on != "" && on != cloudHost && (!ok || !c.Placeable) {
		why = append(why, on+" is not marked as a host the dispatcher may place sessions on")
	}
	if !h.knownFolder(on, dir) {
		if on != "" {
			why = append(why, dir+" on "+on+" is outside the repos of sessions on that host, on the wall or archived")
		} else {
			why = append(why, dir+" is outside the repos of sessions on the wall or archived")
		}
	}
	return why
}

func (h *Hub) approveStart(ctx context.Context, provider, on, dir, mode string, op Operator) error {
	why := append(h.startReasons(on, dir, mode, op.mode()), scriptWhy(ctx)...)
	if len(why) == 0 {
		return nil
	}
	where := dir
	if on != "" {
		where = dir + " on " + on
	}
	who := providerName(provider)
	if op.ID != "" {
		who += " as " + op.Name
	}
	summary := fmt.Sprintf("%s in %s, mode %s: %s", who, where, mode, strings.Join(why, "; "))
	if p := startParent(ctx); p != "dispatcher" {
		summary = "your script " + strings.TrimPrefix(p, "script:") + " wants " + summary
	}
	input := map[string]any{"agent": providerName(provider), "folder": dir, "permission_mode": mode}
	if on != "" {
		input["host"] = on
	}
	if op.ID != "" {
		input["operator"] = op.Name
	}
	allowed, err := h.Dispatcher.askUser(ctx, "start_session", summary, input)
	if err != nil {
		return err
	}
	if !allowed {
		return fmt.Errorf("the user declined starting a session (%s); do not try again unless the user asks", summary)
	}
	if len(why) == 1 && !h.knownFolder(on, dir) {
		h.rememberFolder(on, dir)
	}
	return nil
}

func (a *Agent) askUser(ctx context.Context, tool, summary string, input map[string]any) (bool, error) {
	answer := make(chan bool, 1)
	p := &Pending{ReqID: newID(), Tool: tool, Summary: summary, Input: input, decide: func(ok bool) { answer <- ok }}
	a.event(func() bool {
		a.Pending = append(a.Pending, p)
		return true
	})
	select {
	case ok := <-answer:
		return ok, nil
	case <-ctx.Done():
		a.mu.Lock()
		if i := slices.Index(a.Pending, p); i >= 0 {
			a.Pending = slices.Delete(a.Pending, i, i+1)
		}
		if len(a.Pending) == 0 && a.State == NeedsYou {
			a.State = Working
			a.Activity = "Thinking"
		}
		a.mu.Unlock()
		a.changed()
		return false, fmt.Errorf("the start was canceled before the user answered")
	}
}
