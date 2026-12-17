package main

import (
	"fmt"
	"os"
	"time"
)

const (
	idleCompactAfter      = 50 * time.Minute
	idleCompactMinContext = 50_000
	idleCompactTick       = 30 * time.Second
	cacheTTL              = time.Hour
	// the cache timer starts at the turn's last request and that could be minutes before turn end
	compactDeadline = cacheTTL - 5*time.Minute
)

var compactAfter = idleCompactAfter

func idleCompactDue(idle time.Duration, ctx int, workersBusy, compacted bool) bool {
	return !compacted && !workersBusy && ctx > idleCompactMinContext &&
		idle >= compactAfter && idle < compactDeadline
}

func setCompactAfter() {
	if d, err := time.ParseDuration(os.Getenv("SWITCHBOARD_IDLE_COMPACT_AFTER")); err == nil && d > 0 {
		compactAfter = d
	}
}

func (h *Hub) watchIdle() {
	for range time.Tick(idleCompactTick) {
		h.compactIdleDispatcher()
	}
}

func (h *Hub) workersBusy() bool {
	for _, a := range h.Agents() {
		a.mu.Lock()
		busy := a.Meta.Parent == "dispatcher" && (a.busy() || a.State == Background)
		a.mu.Unlock()
		if busy {
			return true
		}
	}
	return false
}

func (h *Hub) compactIdleDispatcher() {
	busy := h.workersBusy()
	d := h.Dispatcher
	d.mu.Lock()
	ok := providerOf(d.Meta) == "claude" && d.State == Done && d.p != nil && !d.idleFrom.IsZero() && d.editing == 0 && len(d.queue) == 0 &&
		idleCompactDue(clock().Sub(d.idleFrom), d.ctxUsed, busy, d.idleCompacted)
	if !ok {
		d.mu.Unlock()
		return
	}
	d.compacting, d.idleCompacted = true, true
	d.State = Working
	d.Activity = "Compacting"
	d.station = "Think"
	d.TurnFrom = time.Now()
	d.mu.Unlock()
	d.changed()
	if err := d.drv.send(d, "/compact", nil); err != nil {
		d.fail(err)
	}
}

func claudeCompacted(a *Agent, m map[string]any) bool {
	meta, _ := m["compact_metadata"].(map[string]any)
	pre, _ := meta["pre_tokens"].(float64)
	post, _ := meta["post_tokens"].(float64)
	if meta == nil {
		meta, _ = m["compactMetadata"].(map[string]any)
		pre, _ = meta["preTokens"].(float64)
		post, _ = meta["postTokens"].(float64)
	}
	text := "Compacted the conversation"
	if pre > 0 && post > 0 {
		text = fmt.Sprintf("%s from %dk to %dk tokens", text, int(pre)/1000, int(post)/1000)
		a.ctxUsed = int(post)
	}
	a.addEntry(Entry{Kind: EntryNote, Text: text})
	return true
}
