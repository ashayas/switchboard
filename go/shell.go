package main

import (
	"log"
	"maps"
	"path"
	"strings"
	"sync"

	"switchboard/repo"
)

type shellLines map[string]*repo.Lines

type shellCall struct {
	a    *Agent
	key  string
	cmd  string
	base string
	with map[*shellCall]bool
}

type checkout struct {
	mu    sync.Mutex
	tree  string
	seq   int
	next  int
	calls map[string]*shellCall
}

var (
	checkoutMu sync.Mutex
	checkouts  = map[string]*checkout{}
)

func checkoutOf(m Meta) *checkout {
	if !canStage(m) {
		return nil
	}
	checkoutMu.Lock()
	defer checkoutMu.Unlock()
	k := m.Host + "\n" + m.Repo
	if checkouts[k] == nil {
		checkouts[k] = &checkout{}
	}
	return checkouts[k]
}

func (c *checkout) bump() int {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.next++
	return c.next
}

func (c *checkout) settle(seq int, tree string) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if tree != "" && seq > c.seq {
		c.tree, c.seq = tree, seq
	}
}

func (c *checkout) start(a *Agent, id, cmd string) *shellCall {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.calls == nil {
		c.calls = map[string]*shellCall{}
	}
	call := &shellCall{a: a, key: a.Meta.ID + "\n" + id, cmd: cmd, base: c.tree, with: map[*shellCall]bool{}}
	for _, o := range c.calls {
		call.with[o], o.with[call] = true, true
	}
	c.calls[call.key] = call
	return call
}

func (c *checkout) drop(a *Agent) {
	c.mu.Lock()
	defer c.mu.Unlock()
	for k, call := range c.calls {
		if call.a == a {
			c.forget(k, call)
		}
	}
}

func (c *checkout) forget(k string, call *shellCall) []*shellCall {
	var live []*shellCall
	for o := range call.with {
		if c.calls[o.key] == o && o.a != call.a {
			live = append(live, o)
		}
		delete(o.with, call)
	}
	delete(c.calls, k)
	return live
}

func (c *checkout) end(d repo.Direct, call *shellCall, cwd string, others func(*Agent) []repo.Claims) map[*Agent]map[string]*repo.Lines {
	seq := c.bump()
	top, tree, err := d.Snapshot(cwd)
	c.mu.Lock()
	live := c.forget(call.key, call)
	c.mu.Unlock()
	if err != nil {
		log.Printf("shell snapshot %s: %v", call.a.Meta.Title, err)
		return nil
	}
	c.settle(seq, tree)
	if call.base == "" {
		return nil
	}
	files, err := d.LinesBetween(top, call.base, tree)
	if err != nil {
		log.Printf("shell diff %s: %v", call.a.Meta.Title, err)
		return nil
	}
	taken := repo.Claims{}
	for _, cl := range others(call.a) {
		for p, l := range cl.Files {
			if rel, ok := relOn(call.a.Meta.Host, top, p); ok {
				for text := range l.Added {
					taken.Add(rel, '+', text)
				}
				for text := range l.Removed {
					taken.Add(rel, '-', text)
				}
			}
		}
	}
	out := map[*Agent]map[string]*repo.Lines{}
	for p, l := range files {
		var fresh repo.Claims
		for text := range l.Added {
			if t := taken.Files[p]; t == nil || !t.Added[text] {
				fresh.Add(p, '+', text)
			}
		}
		for text := range l.Removed {
			if t := taken.Files[p]; t == nil || !t.Removed[text] {
				fresh.Add(p, '-', text)
			}
		}
		if fresh.Files == nil {
			continue
		}
		for _, a := range owners(p, call, live) {
			if out[a] == nil {
				out[a] = map[string]*repo.Lines{}
			}
			out[a][p] = fresh.Files[p]
		}
	}
	return out
}

func owners(p string, call *shellCall, live []*shellCall) []*Agent {
	all := []*shellCall{call}
	for _, o := range live {
		if o.a != call.a {
			all = append(all, o)
		}
	}
	var named []*shellCall
	for _, o := range all {
		if strings.Contains(o.cmd, p) || strings.Contains(o.cmd, path.Base(p)) {
			named = append(named, o)
		}
	}
	if len(named) > 0 && len(named) < len(all) {
		all = named
	}
	seen := map[*Agent]bool{}
	var out []*Agent
	for _, o := range all {
		if !seen[o.a] {
			seen[o.a] = true
			out = append(out, o.a)
		}
	}
	return out
}

func (a *Agent) shellStart(id, cmd string) {
	if a.replaying || a.hub == nil || a == a.hub.Dispatcher {
		return
	}
	if c := checkoutOf(a.Meta); c != nil {
		c.start(a, id, cmd)
	}
}

func (a *Agent) shellCommand(id, cmd string) {
	if c := checkoutOf(a.Meta); c != nil && !a.replaying {
		c.mu.Lock()
		if call := c.calls[a.Meta.ID+"\n"+id]; call != nil {
			call.cmd = cmd
		}
		c.mu.Unlock()
	}
}

func (a *Agent) shellEnd(id string) {
	if a.replaying || a.hub == nil {
		return
	}
	c := checkoutOf(a.Meta)
	if c == nil {
		return
	}
	c.mu.Lock()
	call := c.calls[a.Meta.ID+"\n"+id]
	c.mu.Unlock()
	if call == nil {
		return
	}
	on, cwd := a.Meta.Host, a.Meta.Cwd
	go func() {
		claims := c.end(repo.Direct{H: hosts.get(on)}, call, cwd, a.hub.checkoutClaims)
		for b, files := range claims {
			b.claimShell(files)
		}
	}()
}

func (h *Hub) checkoutClaims(a *Agent) []repo.Claims {
	m := a.Snapshot().Meta
	var out []repo.Claims
	for _, b := range h.Agents() {
		if o := b.Snapshot().Meta; b != a && b != h.Dispatcher && o.Host == m.Host && o.Repo == m.Repo {
			out = append(out, b.lineClaims())
		}
	}
	return out
}

func (a *Agent) shellDrop() {
	if c := checkoutOf(a.Meta); c != nil {
		c.drop(a)
	}
}

func (a *Agent) claimShell(files map[string]*repo.Lines) {
	a.mu.Lock()
	sh := maps.Clone(a.Meta.Shell)
	if sh == nil {
		sh = shellLines{}
	}
	for rel, l := range files {
		p := joinOn(a.Meta.Host, a.Meta.Repo, rel)
		have := &repo.Lines{Added: map[string]bool{}, Removed: map[string]bool{}}
		if old := sh[p]; old != nil {
			maps.Copy(have.Added, old.Added)
			maps.Copy(have.Removed, old.Removed)
		}
		maps.Copy(have.Added, l.Added)
		maps.Copy(have.Removed, l.Removed)
		sh[p] = have
	}
	a.Meta.Shell = sh
	a.mu.Unlock()
	a.hub.save()
}
