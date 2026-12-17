package main

import (
	"fmt"
	"log"
	"slices"
	"strings"
	"sync"
	"time"

	"switchboard/opmem"
)

const reflectLead = "[switchboard] This session is ending."

var (
	reflectLimit = 2 * time.Minute
	reflectTick  = 250 * time.Millisecond
)

type reflection struct {
	prompt int // under the agent's lock, not mu
	mu     sync.Mutex
	thens  []func()
	skip   chan struct{}
	once   sync.Once
	ending bool
}

func (r *reflection) cancel() { r.once.Do(func() { close(r.skip) }) }

func (a *Agent) noteMemoryTool(has bool) {
	a.mu.Lock()
	a.memTool = has
	a.mu.Unlock()
}

func (a *Agent) reflecting() bool {
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.refl != nil
}

func (a *Agent) owesReflection() bool {
	m := a.Meta
	return m.Operator != "" && m.Unreflected && m.Cloud == nil && (a.p == nil || a.memTool) && !a.waitsForHost()
}

func (a *Agent) reflectsInBulk() bool {
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.refl != nil || (a.p != nil && a.owesReflection())
}

func reflectNote(titles []string) string {
	switch len(titles) {
	case 0:
		return ""
	case 1:
		return titles[0] + " first takes up to 2 minutes to write what it learned to memory."
	}
	return strings.Join(titles, ", ") + " first take up to 2 minutes to write what they learned to memory."
}

func (a *Agent) reflectsOnEnd() bool {
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.refl != nil || a.owesReflection()
}

func (h *Hub) wrapUp(a *Agent, why string, then func(), skip bool) {
	h.scripts.event("session-ending", a, map[string]any{"reason": why})
	a.mu.Lock()
	r := a.refl
	fresh := r == nil && a.owesReflection() && !h.quitting.Load()
	if fresh {
		r = &reflection{thens: []func(){then}, skip: make(chan struct{})}
		a.refl = r
	}
	a.mu.Unlock()
	if fresh {
		go h.reflect(a, r, why)
		return
	}
	if r != nil {
		r.mu.Lock()
		ending := r.ending
		if !ending {
			r.thens = append(r.thens, then)
		}
		r.mu.Unlock()
		if ending {
			then()
		} else if skip {
			r.cancel()
		}
		return
	}
	before := a.Snapshot()
	then()
	if run, ok := h.operatorRunFor(before.Meta); ok && !h.quitting.Load() {
		h.finishRun(a, run, outcome(why, before, ""), true)
	}
}

func (h *Hub) reflect(a *Agent, r *reflection, why string) {
	before := a.Snapshot()
	run, ok := h.operatorRunFor(before.Meta)
	result := ""
	if ok {
		result = h.awaitReflection(a, r, run, before)
	}
	r.mu.Lock()
	r.ending = true
	thens := r.thens
	r.thens = nil
	r.mu.Unlock()
	a.mu.Lock()
	a.Meta.Unreflected = false
	a.mu.Unlock()
	for _, then := range thens {
		then()
	}
	if ok {
		h.finishRun(a, run, outcome(why, before, result), false)
	}
	gone := !slices.Contains(h.Agents(), a)
	a.mu.Lock()
	a.refl = nil
	sentSince := slices.ContainsFunc(a.queue, func(q Queued) bool { return q.ID > r.prompt })
	resend := sentSince && !gone && !h.quitting.Load()
	stopping := a.p != nil && a.stopAsked
	if resend && stopping {
		a.sendAfterStop = true
	} else if resend && a.p == nil {
		a.stopAsked = false
	}
	a.mu.Unlock()
	a.changed()
	h.save()
	if resend && !stopping {
		go a.flushQueued()
	}
}

func (h *Hub) awaitReflection(a *Agent, r *reflection, run *operatorRun, before Snapshot) string {
	from := len(before.Entries)
	text := reflectPrompt(run, before.State)
	a.mu.Lock()
	pend := a.Pending
	a.Pending = nil
	a.queueID++
	id := a.queueID
	r.prompt = id
	a.queue = append(a.queue, Queued{ID: id, Text: text, From: "switchboard"})
	live := a.p != nil && (a.busy() || a.State == NeedsYou)
	a.mu.Unlock()
	for _, p := range pend {
		if p.decide != nil {
			p.decide(false)
			continue
		}
		a.drv.answer(a, p, false, false, nil, "Switchboard declined this because the session is ending.")
	}
	a.changed()
	if live {
		a.drv.interrupt(a)
	} else {
		a.SendFrom("", "switchboard")
	}
	result := "reflected"
	limit := time.NewTimer(reflectLimit)
	defer limit.Stop()
	tick := time.NewTicker(reflectTick)
	defer tick.Stop()
wait:
	for {
		select {
		case <-r.skip:
			result = "reflection skipped"
			break wait
		case <-limit.C:
			result = "reflection cut off"
			break wait
		case <-tick.C:
			if s := a.Snapshot(); sentFrom(s.Entries, from, text) && !s.State.busy() && s.State != NeedsYou {
				break wait
			}
		}
	}
	if s := a.Snapshot(); result == "reflected" && (s.State == Failed || s.Err != "") {
		result = "reflection failed"
	}
	a.mu.Lock()
	a.queue = slices.DeleteFunc(a.queue, func(q Queued) bool { return q.ID == id })
	a.mu.Unlock()
	return result
}

func (s State) busy() bool { return s == Working || s == Starting }

func sentFrom(es []Entry, from int, text string) bool {
	return from <= len(es) && slices.ContainsFunc(es[from:], func(e Entry) bool { return e.Kind == EntryUser && e.Text == text })
}

func (h *Hub) finishRun(a *Agent, run *operatorRun, outcome string, keep bool) {
	s := a.Snapshot()
	var cost *float64
	if !s.CostUnknown {
		c := s.Cost
		cost = &c
	}
	if err := run.finish(outcome, cost, keep); err != nil {
		log.Printf("operator %s run log: %v", run.Op.Name, err)
	}
}

func outcome(why string, s Snapshot, result string) string {
	out := why
	switch s.State {
	case Working, Starting, NeedsYou, Interrupted:
		out += " mid-turn"
	case Failed:
		out += " after it failed: " + oneLine(s.Err)
	}
	if result != "" {
		out += ", " + result
	}
	return out
}

func reflectPrompt(run *operatorRun, st State) string {
	p := fmt.Sprintf(reflectLead+" Before it does, look back on it and keep what will help your later runs as %s: lasting facts about the user, this repo or your specialty, and what worked or did not. ", run.Op.Name)
	switch st {
	case Working, Starting, NeedsYou, Interrupted:
		p += "Your last turn was cut short; reflect on what you have and do not finish it. "
	case Failed:
		p += "Your last turn failed; reflect on what you have. "
	}
	p += "Write each lesson with the " + memoryTool + " tool, scope repo when it only applies here. Replace entries this session showed to be out of date and delete ones it showed to be wrong. Leave out what the repo or this conversation already records. If you learned nothing lasting, write nothing. "
	if size, err := run.Store.Size(); err == nil && size > opmem.Cap {
		p += fmt.Sprintf("Your memory holds %s, over its limit of %s. Search it all, merge entries that overlap into one with replace, and delete the stale or least useful ones until it is under the limit. ", kb(size), kb(opmem.Cap))
	}
	return p + "Do no other work. End with one sentence on what you kept."
}
