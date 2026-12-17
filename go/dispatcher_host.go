package main

import (
	"context"
	"errors"
	"os"
	"runtime"
	"slices"
	"strings"
	"time"

	"switchboard/host"
)

type dispCheck struct {
	on     string
	agents []string
	goos   string
	fail   string
}

func fixDispatcherPlace(s *Settings) {
	if s.DispatcherHost != "" {
		if _, ok := s.host(s.DispatcherHost); !ok {
			s.DispatcherHost = ""
		}
	}
	if _, ok := s.account(s.DispatcherHost, s.DispatcherAccount); !ok {
		s.DispatcherAccount = ""
	}
}

func dispatcherHome(on string) string {
	if on != "" {
		return "~"
	}
	home, _ := os.UserHomeDir()
	return home
}

func (h *Hub) dispatcherHost() string {
	d := h.Dispatcher
	d.mu.Lock()
	defer d.mu.Unlock()
	return d.Meta.Host
}

func (h *Hub) restoreDispatcher() {
	d := h.Dispatcher
	m := d.Meta
	if m.HostProc != "" {
		h.queueCleanup(pendingCleanup{Meta: m, Proc: m.HostProc})
		d.Meta.HostProc = ""
	}
	switch {
	case !m.Launched:
	case m.Host == "":
		d.drv.history(d)
	default:
		h.queueOnHost(m.Host, func() { h.lateHistory(d) })
	}
}

func (h *Hub) placeDispatcher() {
	if h.demo {
		return
	}
	set := h.Settings()
	on, account := set.DispatcherHost, set.DispatcherAccount
	d := h.Dispatcher
	d.mu.Lock()
	if d.Meta.Host == on && d.Meta.Account == account {
		d.mu.Unlock()
		return
	}
	if d.p != nil && (d.busy() || len(d.Pending) > 0) {
		d.mu.Unlock()
		return
	}
	old := d.p
	d.p = nil
	if old != nil {
		d.costBase += d.procCost
		d.procCost = 0
	}
	var away pendingCleanup
	if ref := d.Meta.HostProc; ref != "" && d.Meta.Host != "" && hostState(d.Meta.Host) != host.Connected {
		away = pendingCleanup{Meta: d.Meta, Proc: ref}
	}
	moved := d.Meta.Host != on
	d.Meta.Host, d.Meta.Account = on, account
	d.Meta.ID, d.Meta.Thread, d.Meta.Launched, d.Meta.HostProc = newID(), "", false, ""
	d.Meta.Cwd = dispatcherHome(on)
	if d.State == Failed {
		d.State, d.Err = Done, ""
	}
	if moved {
		d.addEntry(Entry{Kind: EntryNote, Text: "The dispatcher now runs on " + hostLabel(on) + " and starts a new conversation there."})
	}
	d.mu.Unlock()
	if away.Proc != "" {
		h.queueCleanup(away)
	}
	if old != nil {
		old.stop()
	}
	d.changed()
	go h.save()
	go h.checkDispatcher()
}

func foundAgents(find func(string) (string, error)) ([]string, error) {
	var out []string
	var why error
	for _, p := range providers {
		path, err := find(p)
		if err != nil && why == nil {
			why = err
		}
		if path != "" {
			out = append(out, p)
		}
	}
	if len(out) > 0 {
		return out, nil
	}
	return nil, why
}

func dispatcherAgentsOn(h *Hub, on, account string) ([]string, error) {
	return foundAgents(func(p string) (string, error) { return agentOn(h, on, account, p) })
}

func hostOS(on string) string {
	if on == "" {
		return runtime.GOOS
	}
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	info, _ := hosts.get(on).Info(ctx)
	return info.OS
}

func (h *Hub) checkDispatcher() {
	d := h.Dispatcher
	d.mu.Lock()
	on, account := d.Meta.Host, d.Meta.Account
	d.mu.Unlock()
	next := dispCheck{on: on}
	if on != "" && hostState(on) == host.Connected {
		agents, err := dispatcherAgentsOn(h, on, account)
		next.agents, next.goos = agents, hostOS(on)
		if err != nil {
			next.fail = err.Error()
		}
		if len(agents) > 0 && agents[0] == "claude" {
			if err := claudeSignedIn(h, Meta{Host: on, Account: account}); err != nil {
				next.fail = err.Error()
			}
		}
	}
	h.mu.Lock()
	same := h.disp.on == next.on && h.disp.goos == next.goos && h.disp.fail == next.fail && slices.Equal(h.disp.agents, next.agents)
	h.disp = next
	h.mu.Unlock()
	if !same {
		d.changed()
		h.each(func(v *View) { v.s.Update(v.fillEmptyAgents) })
	}
}

func (h *Hub) dispatcherAgents() (on string, agents []string, goos string, known bool, fail string) {
	on = h.dispatcherHost()
	if on == "" {
		return "", h.agentsHere(), runtime.GOOS, true, ""
	}
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.disp.on != on || h.disp.goos == "" {
		return on, nil, "", false, ""
	}
	return on, h.disp.agents, h.disp.goos, true, h.disp.fail
}

func (h *Hub) dispatcherWarning() string {
	on, agents, goos, known, fail := h.dispatcherAgents()
	return dispatcherWarning(on, hostState(on) == host.Connected, known, agents, goos, fail)
}

func dispatcherWarning(on string, connected, known bool, agents []string, goos, fail string) string {
	switch {
	case fail != "":
		return fail
	case len(agents) > 0:
		return ""
	case on == "":
		return noAgentText()
	case !connected:
		return "The dispatcher runs on " + on + ", which is unreachable. Messages to it wait until it is back."
	case !known:
		return ""
	}
	return noAgentOnText(on, goos)
}

func installList(goos string) string {
	var cmds []string
	for _, p := range providers {
		cmds = append(cmds, providerName(p)+" with `"+installCommand(p, goos)+"`")
	}
	return strings.Join(cmds[:len(cmds)-1], ", ") + " or " + cmds[len(cmds)-1]
}

func noAgentText() string {
	return "No coding agent is installed, so the dispatcher cannot run. Install one in a terminal, then send again: " +
		installList(runtime.GOOS) + ". Or pick a host for the dispatcher in Settings > Hosts."
}

func noAgentOnText(on, goos string) string {
	return "No coding agent is installed on " + on + ", so the dispatcher cannot run. Install one there, then send again: " +
		installList(goos) + "."
}

func (h *Hub) pickDispatcher() error {
	if h.demo {
		return nil
	}
	d := h.Dispatcher
	d.mu.Lock()
	on, account, cwd := d.Meta.Host, d.Meta.Account, d.Meta.Cwd
	d.mu.Unlock()
	if err := h.hostReady(on); err != nil {
		return err
	}
	p := ""
	if on == "" {
		if p = firstInstalled(h.installedHere); p == "" {
			return errors.New(noAgentText())
		}
	} else {
		agents, err := dispatcherAgentsOn(h, on, account)
		if err != nil {
			return err
		}
		if len(agents) == 0 {
			return errors.New(noAgentOnText(on, hostOS(on)))
		}
		p = agents[0]
	}
	if on != "" && strings.HasPrefix(cwd, "~") {
		cwd = remoteHome(on, cwd)
	}
	d.mu.Lock()
	defer d.mu.Unlock()
	if d.Meta.Host != on {
		return nil
	}
	d.Meta.Cwd = cwd
	if providerOf(d.Meta) != p && d.p == nil {
		d.Meta.Provider = p
		if p == "claude" {
			d.Meta.Provider = ""
		}
		d.Meta.ID, d.Meta.Thread, d.Meta.Launched = newID(), "", false
		d.Meta.Model, d.Meta.Effort = "", ""
		d.drv = driverFor(p)
	}
	return nil
}
