package main

import (
	"context"
	"fmt"
	"slices"
	"sort"
	"strings"
	"time"

	"switchboard/host"
	"switchboard/sys"
)

func (a *Agent) pid() int {
	a.mu.Lock()
	p := a.p
	a.mu.Unlock()
	if p == nil || p.hp == nil {
		return 0
	}
	return p.hp.Pid()
}

type sessionLoad struct {
	a *Agent
	u sys.Usage
}

func (h *Hub) sessionLoads(on string) []sessionLoad {
	var agents []*Agent
	var pids []int
	for _, a := range h.Agents() {
		if a.Snapshot().Meta.Host != on {
			continue
		}
		if pid := a.pid(); pid != 0 {
			agents = append(agents, a)
			pids = append(pids, pid)
		}
	}
	if len(pids) == 0 {
		return nil
	}
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	usage, err := h.hostFor(on).Usage(ctx, pids)
	if err != nil {
		return nil
	}
	var out []sessionLoad
	for i, a := range agents {
		if u := usage[pids[i]]; u.RSS > 0 {
			out = append(out, sessionLoad{a, u})
		}
	}
	slices.SortFunc(out, func(x, y sessionLoad) int { return int(y.u.CPU - x.u.CPU) })
	return out
}

func (l sessionLoad) String() string {
	s := l.a.Snapshot()
	t := fmt.Sprintf("%s (%s, %s): %.0f%% CPU, %.1f GB", s.Meta.Title, s.Meta.ID[:8], s.State, l.u.CPU, float64(l.u.RSS)/(1<<20))
	if l.u.Top != "" {
		t += ", busiest process " + l.u.Top
	}
	if c := workCounts(background(s.Subs)); c != "" {
		t += ", running " + c + " in the background"
	}
	return t
}

func (h *Hub) loadReportFor(on string) (string, error) {
	if on == hostLabel("") {
		on = ""
	}
	if on != "" {
		if err := h.hostReady(on); err != nil {
			return "", err
		}
		return h.hostLoadReport(on), nil
	}
	parts := []string{h.hostLoadReport("")}
	for _, name := range h.busyHosts() {
		parts = append(parts, h.hostLoadReport(name))
	}
	return strings.Join(parts, "\n\n"), nil
}

func (h *Hub) busyHosts() []string {
	seen := map[string]bool{}
	var out []string
	for _, a := range h.Agents() {
		s := a.Snapshot()
		if s.Meta.Host == "" || seen[s.Meta.Host] || !(s.State == Working || s.State == Starting || s.State == NeedsYou) {
			continue
		}
		if hostState(s.Meta.Host) == host.Connected {
			seen[s.Meta.Host] = true
			out = append(out, s.Meta.Host)
		}
	}
	sort.Strings(out)
	return out
}

func (h *Hub) loadOf(on string) (sys.Load, error) {
	if on == "" {
		return sys.ReadLoad(), nil
	}
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	return hosts.get(on).Load(ctx)
}

func (h *Hub) hostLoadReport(on string) string {
	var b strings.Builder
	name := "The machine"
	if on != "" {
		name = "Host " + on
	}
	s, err := h.loadOf(on)
	if err != nil {
		return fmt.Sprintf("%s: could not read its load: %v.", name, err)
	}
	there := ""
	if on != "" {
		there = " there"
	}
	fmt.Fprintf(&b, "%s: %s.\n", name, s)
	switch {
	case s.Overloaded():
		b.WriteString("It is overloaded. Do not start sessions" + there + " until it recovers.\n")
	case !s.Calm():
		b.WriteString("It is busy. Start at most one session" + there + " that builds or tests.\n")
	default:
		b.WriteString("It has room.\n")
	}
	ls := h.sessionLoads(on)
	if len(ls) == 0 {
		if on == "" {
			b.WriteString("No session has a running process.")
		} else {
			b.WriteString("No session there has a running process.")
		}
		return b.String()
	}
	b.WriteString("Sessions with a running process, busiest first:\n")
	for _, l := range ls {
		b.WriteString("- " + l.String() + "\n")
	}
	return strings.TrimSpace(b.String())
}

func (h *Hub) watchLoad() {
	watches := map[string]*sys.LoadWatch{}
	for range time.Tick(15 * time.Second) {
		for _, on := range append([]string{""}, h.busyHosts()...) {
			w := watches[on]
			if w == nil {
				w = &sys.LoadWatch{}
				watches[on] = w
			}
			s, err := h.loadOf(on)
			if err != nil {
				continue
			}
			msg := w.Step(s)
			if msg == "" || (on == "" && !h.anyWorking()) {
				continue
			}
			if on != "" {
				msg = strings.Replace(msg, "The machine", "Host "+on, 1)
			}
			var heavy []string
			for i, l := range h.sessionLoads(on) {
				if i == 3 {
					break
				}
				heavy = append(heavy, l.String())
			}
			if len(heavy) > 0 {
				msg += " Busiest sessions: " + strings.Join(heavy, "; ") + "."
			}
			if s.Overloaded() {
				h.scripts.event("overloaded", nil, map[string]any{"host": on, "message": msg})
			} else {
				h.scripts.event("recovered", nil, map[string]any{"host": on, "message": msg})
			}
			h.mu.Lock()
			h.reports = append(h.reports, msg)
			h.mu.Unlock()
			h.flushReports()
		}
	}
}

func (h *Hub) anyWorking() bool {
	for _, a := range h.Agents() {
		if st := a.Snapshot(); a != h.Dispatcher && st.Meta.Host == "" && (st.State == Working || st.State == Starting) {
			return true
		}
	}
	return false
}
