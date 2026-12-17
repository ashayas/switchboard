package main

import (
	"context"
	"errors"
	"fmt"
	"log"
	"slices"
	"time"

	"switchboard/host"
	"switchboard/hostd"
)

func (h *Hub) queueOnHost(name string, fn func()) {
	h.mu.Lock()
	h.hostQueue[name] = append(h.hostQueue[name], fn)
	h.mu.Unlock()
	if hostState(name) == host.Connected {
		h.flushHostQueue(name)
	}
}

var retryDelay = 30 * time.Second

func (h *Hub) retryOnHost(name string, fn func()) {
	time.AfterFunc(retryDelay, func() { h.queueOnHost(name, fn) })
}

func (h *Hub) flushHostQueue(name string) {
	h.mu.Lock()
	list := h.hostQueue[name]
	delete(h.hostQueue, name)
	h.mu.Unlock()
	for _, fn := range list {
		go fn()
	}
}

func (h *Hub) cleanUp(m Meta, dropWorktree bool) error {
	if m.Repo != "" {
		dropCheckpoints(m.Host, m.Repo, m.ID)
	}
	if dropWorktree {
		if err := removeWorktree(m); err != nil {
			return fmt.Errorf("remove worktree %s: %w", m.Worktree, err)
		}
	}
	return nil
}

type pendingCleanup struct {
	Meta     Meta   `json:"meta"`
	Worktree bool   `json:"worktree,omitempty"`
	Proc     string `json:"proc,omitempty"`
	Remove   bool   `json:"remove,omitempty"`
}

func (h *Hub) queueCleanup(c pendingCleanup) {
	h.queueCleanupLoaded(c)
	go h.save()
}

func (h *Hub) queueCleanupLoaded(c pendingCleanup) {
	h.mu.Lock()
	h.cleanups = append(h.cleanups, c)
	h.mu.Unlock()
	var run func()
	run = func() {
		var err error
		if c.Proc != "" {
			err = h.endProc(c.Meta.Host, c.Proc)
		}
		if err == nil && c.Remove {
			err = h.cleanUp(c.Meta, c.Worktree)
		}
		if errors.Is(err, errNoHelper) {
			log.Printf("clean up %s on %s: %v; kept until it does", c.Meta.Title, c.Meta.Host, err)
			h.mu.Lock()
			h.hostQueue[c.Meta.Host] = append(h.hostQueue[c.Meta.Host], run)
			h.mu.Unlock()
			return
		}
		if err != nil {
			if linkFailure(c.Meta.Host, err) {
				log.Printf("clean up %s on %s: %v; trying again", c.Meta.Title, c.Meta.Host, err)
				h.retryOnHost(c.Meta.Host, run)
				return
			}
			log.Printf("clean up %s on %s: %v", c.Meta.Title, c.Meta.Host, err)
		}
		h.mu.Lock()
		h.cleanups = slices.DeleteFunc(h.cleanups, func(x pendingCleanup) bool { return x.Meta.ID == c.Meta.ID && x.Proc == c.Proc && x.Remove == c.Remove })
		h.mu.Unlock()
		h.save()
	}
	h.queueOnHost(c.Meta.Host, run)
}

func linkFailure(on string, err error) bool {
	return errors.Is(err, host.ErrOffline) || errors.Is(err, context.DeadlineExceeded) || hostState(on) != host.Connected
}

var errNoHelper = errors.New("the host does not run its helper, which holds the process")

func (h *Hub) endProc(on, ref string) error {
	hh, ok := hosts.get(on).(*hostd.Host)
	if !ok {
		if hostState(on) != host.Connected {
			return host.ErrOffline
		}
		return h.endWithoutHelper(on, ref)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
	defer cancel()
	build, id := hostd.SplitRef(ref)
	if build != "" && build != hh.DaemonBuild() {
		old, err := h.oldHelper(ctx, hh, build)
		if err != nil {
			return err
		}
		defer h.closeOldHelper(old)
		hh = old
	}
	if err := hh.Forget(ctx, id); err != nil && !errors.Is(err, hostd.ErrGone) {
		return err
	}
	return nil
}
