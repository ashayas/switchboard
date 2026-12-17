package main

import (
	"cmp"
	"context"
	"errors"
	"os"
	"path"
	"path/filepath"
	"slices"
	"time"
)

type accountRoom struct {
	name string
	room float64
}

// room is what is left under the tighter of the two limits, -1 when never read
func roomOf(l Limits, ok bool) float64 {
	if !ok || !l.HasFive && !l.HasWeek {
		return -1
	}
	used := 0.0
	if l.HasFive {
		used = l.Five
	}
	if l.HasWeek {
		used = max(used, l.Week)
	}
	return 100 - used
}

func (h *Hub) accountRooms(on, provider string) []accountRoom {
	all := h.Limits()
	names := []string{""}
	for _, a := range h.Settings().accounts(on) {
		names = append(names, a.Name)
	}
	var out []accountRoom
	for _, n := range names {
		l, ok := all[accountKey(Meta{Provider: provider, Host: on, Account: n})]
		out = append(out, accountRoom{n, roomOf(l, ok)})
	}
	return out
}

func bestRoom(list []accountRoom) (accountRoom, bool) {
	if len(list) == 0 {
		return accountRoom{}, false
	}
	best := list[0]
	for _, r := range list[1:] {
		if r.room > best.room {
			best = r
		}
	}
	return best, true
}

func accountLabel(name string) string { return cmp.Or(name, "Default") }

// only claude keeps its whole conversation in one file switchboard can find
func (h *Hub) roomElsewhere(a *Agent) (accountRoom, bool) {
	s := a.Snapshot()
	if s.State != Waiting || s.Meta.Cloud != nil || cmp.Or(s.Meta.Provider, "claude") != "claude" || a == h.Dispatcher {
		return accountRoom{}, false
	}
	list := slices.DeleteFunc(h.accountRooms(s.Meta.Host, "claude"), func(r accountRoom) bool { return r.name == s.Meta.Account || r.room <= 0 })
	return bestRoom(list)
}

func (h *Hub) moveAccount(a *Agent, to string) error {
	m := a.Snapshot().Meta
	next := m
	next.Account = to
	from, dest := claudeConfigDir(h, m), claudeConfigDir(h, next)
	if from == dest {
		return errors.New("both accounts use the same Claude folder")
	}
	if m.Host == "" {
		cwd := realPath(m.Cwd)
		src := filepath.Join(claudeProjectDirIn(from, cwd), m.ID+".jsonl")
		dst := filepath.Join(claudeProjectDirIn(dest, cwd), m.ID+".jsonl")
		b, err := os.ReadFile(src)
		if err != nil {
			return err
		}
		if err := os.MkdirAll(filepath.Dir(dst), 0o700); err != nil {
			return err
		}
		if err := os.WriteFile(dst, b, 0o600); err != nil {
			return err
		}
	} else {
		ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
		defer cancel()
		hh := hosts.get(m.Host)
		cwd, err := hh.RealPath(ctx, m.Cwd)
		if err != nil {
			cwd = path.Clean(m.Cwd)
		}
		dir := claudeProjectDirOn(dest, cwd)
		if err := hh.MkdirAll(ctx, dir, 0o700); err != nil {
			return err
		}
		if err := hh.CopyFile(ctx, claudeProjectDirOn(from, cwd)+"/"+m.ID+".jsonl", dir+"/"+m.ID+".jsonl"); err != nil {
			return err
		}
	}
	a.mu.Lock()
	a.Meta.Account = to
	a.Meta.ResumeAt = time.Time{}
	a.addEntry(Entry{Kind: EntryNote, Text: "Moved to the " + accountLabel(to) + " account"})
	a.mu.Unlock()
	h.save()
	a.halt()
	a.SendFrom("[switchboard] The session moved to another account that has room. Carry on where you left off.", "switchboard")
	return nil
}

func (v *View) continueElsewhere(a *Agent, r accountRoom) {
	go func() {
		if err := v.hub.moveAccount(a, r.name); err != nil {
			a.mu.Lock()
			a.addEntry(Entry{Kind: EntryError, Text: "Could not move to the " + accountLabel(r.name) + " account: " + err.Error()})
			a.mu.Unlock()
			a.changed()
		}
	}()
}
