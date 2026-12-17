package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"switchboard/host"
	"switchboard/hostd"
)

func (h *Hub) keepsRunning(m Meta) bool {
	if m.Host == "" || m.HostProc == "" {
		return false
	}
	c, ok := h.Settings().host(m.Host)
	return !ok || !c.StopOnQuit
}

func (h *Hub) detachKept(kept map[string]bool) {
	for on := range kept {
		if hh, ok := hosts.get(on).(*hostd.Host); ok {
			hh.Detach()
		}
	}
}

func gapNote(a *Agent) {
	a.event(func() bool {
		a.addEntry(Entry{Kind: EntryNote, Text: "Earlier output is not available."})
		return true
	})
}

func lineFunc(a *Agent, p *proc) func([]byte) {
	read := driverLines(a, p)
	if read == nil {
		return nil
	}
	return func(line []byte) {
		if line == nil {
			gapNote(a)
			return
		}
		read(line)
	}
}

func driverLines(a *Agent, p *proc) func([]byte) {
	switch d := a.drv.(type) {
	case *codexDriver:
		return func(line []byte) {
			if msg, ok := p.route(line); ok {
				d.handle(a, p, msg)
			}
		}
	case *geminiDriver:
		p.rpcTag = true
		return func(line []byte) {
			if msg, ok := p.route(line); ok {
				d.handle(a, p, msg)
			}
		}
	case claudeDriver:
		return func(line []byte) {
			var msg map[string]any
			if json.Unmarshal(line, &msg) != nil {
				return
			}
			a.event(func() bool { return claudeApply(a, p, msg) })
		}
	}
	return nil
}

func (h *Hub) adopt(a *Agent) {
	m := a.Snapshot().Meta
	hh, ok := hosts.get(m.Host).(*hostd.Host)
	build, procID := hostd.SplitRef(m.HostProc)
	gone := func(why string, end bool) {
		log.Printf("adopt %s on %s: %s", m.Title, m.Host, why)
		if end && hh != nil {
			ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
			if err := hh.Forget(ctx, procID); err != nil {
				log.Printf("end %s on %s: %v", m.Title, m.Host, err)
			}
			cancel()
		}
		if hh != nil {
			h.closeOldHelper(hh)
		}
		a.mu.Lock()
		a.Meta.HostProc = ""
		a.mu.Unlock()
		h.lateHistory(a)
		a.mu.Lock()
		a.State, a.Activity = Interrupted, ""
		if a.Meta.Last != "background" {
			a.Meta.Last = "interrupted"
		}
		a.mu.Unlock()
		a.changed()
		h.noteInterrupted(a)
		go h.save()
		go a.flushQueued()
	}
	again := func(err error) bool {
		if !errors.Is(err, host.ErrOffline) && !errors.Is(err, context.DeadlineExceeded) {
			return false
		}
		log.Printf("adopt %s on %s: %v; trying again", m.Title, m.Host, err)
		h.retryOnHost(m.Host, func() { h.adopt(a) })
		return true
	}
	if !ok {
		if err := h.endWithoutHelper(m.Host, m.HostProc); err != nil {
			if again(err) {
				return
			}
			log.Printf("adopt %s on %s: could not end it under the helper: %v", m.Title, m.Host, err)
		}
		gone("the host has no helper", false)
		return
	}
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Minute)
	defer cancel()
	if build != "" && build != hh.DaemonBuild() {
		old, err := h.oldHelper(ctx, hh, build)
		if err != nil {
			if !again(err) {
				gone("the helper build that ran it is gone: "+err.Error(), false)
			}
			return
		}
		hh = old
	}
	a.mu.Lock()
	stopped := a.stopped
	a.mu.Unlock()
	if stopped || !slices.Contains(h.Agents(), a) {
		if err := hh.Forget(ctx, procID); err != nil {
			log.Printf("end %s on %s: %v", m.Title, m.Host, err)
		}
		a.mu.Lock()
		a.Meta.HostProc = ""
		a.mu.Unlock()
		go h.save()
		go a.flushQueued()
		h.closeOldHelper(hh)
		return
	}
	procs, err := hh.Procs(ctx)
	if err != nil {
		if !again(err) {
			gone(err.Error(), true)
		}
		return
	}
	i := slices.IndexFunc(procs, func(p hostd.ProcInfo) bool { return p.Proc == procID })
	if i < 0 {
		gone("the helper does not have the process", false)
		return
	}
	info := procs[i]
	lines, err := hh.Log(ctx, info.Proc)
	if err != nil {
		if !again(err) {
			gone(err.Error(), true)
		}
		return
	}
	var last uint64
	for _, l := range lines {
		last = max(last, l.Seq)
	}
	answered, nextID := adoptAnswers(lines)
	p := &proc{done: make(chan struct{}), waits: map[string]chan rpcMsg{}, on: m.Host, nextID: nextID, ready: make(chan struct{})}
	p.muted.Store(true)
	read := lineFunc(a, p)
	if read == nil {
		gone("the session's agent cannot be adopted", true)
		return
	}
	if d, ok := a.drv.(*geminiDriver); ok {
		lost := 0
		if logGaps(lines).missed > 0 {
			lost = nextID
		}
		read = geminiAdoptLines(a, d, lines, read, lost)
	}
	var bmu sync.Mutex
	var held [][]byte
	live := false
	hp, _, err := hh.Adopt(ctx, info.Proc, last, func(hp host.Proc) {
		p.hp, p.stderr = hp, stderrOf{hp}
		close(p.ready)
	}, func(line []byte) {
		bmu.Lock()
		if !live {
			held = append(held, append([]byte(nil), line...))
			bmu.Unlock()
			return
		}
		bmu.Unlock()
		read(line)
	})
	if err != nil {
		if !again(err) {
			gone(err.Error(), true)
		}
		return
	}
	h.keepToken(a, info.Note)
	a.noteMemoryTool(len(info.Note) == 32 && h.mcpServer() != nil)
	if port := h.mcpPort(); port != 0 {
		if _, err := hh.Relay(ctx, port); err != nil {
			log.Printf("tool server for %s on %s: %v", m.Title, m.Host, err)
		}
	}
	if _, ok := a.drv.(claudeDriver); ok {
		if b, err := claudeTranscript(h, m); err == nil {
			a.event(func() bool {
				claudeReplayUntil(a, b, info.Started)
				return true
			})
		}
	}
	if d, ok := a.drv.(*codexDriver); ok {
		a.event(func() bool {
			codexReplayThread(a, d, lines)
			return true
		})
	}
	open := openTurn(a.drv, lines)
	a.mu.Lock()
	a.replaying, a.replayEnded, a.liveReplay = true, false, true
	a.State, a.Activity = Done, ""
	a.mu.Unlock()
	var prev uint64
	for _, l := range lines {
		if l.Seq > prev+1 {
			gapNote(a)
		}
		prev = l.Seq
		if !l.In {
			read(l.Data)
			continue
		}
		if e, ok := sentEntry(a.drv, l.Data); ok {
			a.event(func() bool {
				if e.Text = a.replayWidgetReplies(e.Text); (e.Text == "" || strings.HasPrefix(e.Text, "<")) && len(e.Images) == 0 {
					return false
				}
				a.addEntry(e)
				return true
			})
		}
	}
	p.muted.Store(false)
	ended, ok := a.finishAdopt(p, open, answered)
	a.mu.Lock()
	deny := slices.DeleteFunc(a.replayDeny, func(q *Pending) bool { return answered[q.ReqID] })
	a.replayDeny = nil
	a.mu.Unlock()
	if !ok {
		if err := hh.Forget(ctx, info.Proc); err != nil {
			log.Printf("end %s on %s: %v", m.Title, m.Host, err)
		}
		h.closeOldHelper(hh)
		a.changed()
		go h.save()
		return
	}
	bmu.Lock()
	for len(held) > 0 {
		line := held[0]
		held = held[1:]
		bmu.Unlock()
		read(line)
		bmu.Lock()
	}
	live = true
	bmu.Unlock()
	for _, b := range p.unansweredReplies(answered) {
		_ = hp.Write(append(b, '\n'))
	}
	for _, q := range deny {
		go a.drv.answer(a, q, false, false, nil, readOnlyRefusal)
	}
	go func() {
		<-hp.Done()
		err := hp.Err()
		p.lost = hp.Lost()
		if r, ok := hp.(interface{ Reaped() bool }); ok {
			p.reaped = r.Reaped()
		}
		close(p.done)
		a.exited(p, err)
		h.closeOldHelper(hh)
	}()
	a.changed()
	a.mu.Lock()
	atQuit := a.lastAtQuit
	a.mu.Unlock()
	midTurn := atQuit == "interrupted" || atQuit == "background"
	switch {
	case len(a.Snapshot().Pending) > 0:
		if midTurn {
			h.alert(a)
		}
	case ended:
		if s := a.Snapshot(); midTurn && s.State == Background {
			go h.report(a, "finished its turn, "+strings.ToLower(waitingOn(s.Subs)))
		} else if midTurn {
			go h.done(a)
		}
		go a.flushQueued()
	default:
		go a.flushQueued()
	}
}

type gaps struct {
	missed int
	end    uint64
}

func logGaps(lines []hostd.LogLine) gaps {
	var g gaps
	var prev uint64
	for _, l := range lines {
		if l.Seq > prev+1 {
			g.missed += int(l.Seq - prev - 1)
			g.end = l.Seq
		}
		prev = l.Seq
	}
	return g
}

func adoptAnswers(lines []hostd.LogLine) (map[string]bool, int) {
	g := logGaps(lines)
	answered, nextID := map[string]bool{}, 0
	for _, l := range lines {
		var msg map[string]any
		if json.Unmarshal(l.Data, &msg) != nil {
			continue
		}
		if !l.In {
			if l.Seq < g.end {
				if id := requestID(msg); id != "" {
					answered[id] = true
				}
			}
			continue
		}
		if r, _ := msg["response"].(map[string]any); msg["type"] == "control_response" {
			if id, _ := r["request_id"].(string); id != "" {
				answered[id] = true
			}
		}
		if id, ok := msg["id"]; ok {
			raw, _ := json.Marshal(id)
			if msg["method"] == nil {
				answered[string(raw)] = true
			} else if n, err := strconv.Atoi(strings.Trim(string(raw), `"`)); err == nil && n > nextID {
				nextID = n
			}
		}
	}
	return answered, nextID + g.missed
}

func requestID(msg map[string]any) string {
	if msg["type"] == "control_request" {
		id, _ := msg["request_id"].(string)
		return id
	}
	if id, ok := msg["id"]; ok && msg["method"] != nil {
		raw, _ := json.Marshal(id)
		return string(raw)
	}
	return ""
}

func sentEntry(drv driver, line []byte) (Entry, bool) {
	var m map[string]any
	if json.Unmarshal(line, &m) != nil {
		return Entry{}, false
	}
	texts := func(parts []any) string {
		var out []string
		for _, x := range parts {
			if p, _ := x.(map[string]any); p != nil && p["type"] == "text" {
				if t, _ := p["text"].(string); t != "" {
					out = append(out, t)
				}
			}
		}
		return strings.Join(out, "\n\n")
	}
	params, _ := m["params"].(map[string]any)
	switch drv.(type) {
	case claudeDriver:
		if m["type"] != "user" {
			return Entry{}, false
		}
		msg, _ := m["message"].(map[string]any)
		if t, ok := msg["content"].(string); ok && t != "" {
			return Entry{Kind: EntryUser, Text: t}, true
		}
		return claudeReplayUser(msg["content"])
	case *codexDriver:
		if m["method"] != "turn/start" {
			return Entry{}, false
		}
		input, _ := params["input"].([]any)
		if t := texts(input); t != "" {
			return Entry{Kind: EntryUser, Text: t}, true
		}
	case *geminiDriver:
		if m["method"] != "session/prompt" {
			return Entry{}, false
		}
		prompt, _ := params["prompt"].([]any)
		if t := strings.TrimSpace(texts(prompt)); t != "" {
			return Entry{Kind: EntryUser, Text: t}, true
		}
	}
	return Entry{}, false
}

func codexReplayThread(a *Agent, d *codexDriver, lines []hostd.LogLine) {
	ids := map[string]bool{}
	for _, l := range lines {
		var m struct {
			ID     json.RawMessage `json:"id"`
			Method string          `json:"method"`
		}
		if json.Unmarshal(l.Data, &m) != nil {
			continue
		}
		if l.In && (m.Method == "thread/start" || m.Method == "thread/resume") {
			ids[string(m.ID)] = true
			continue
		}
		if l.In || m.Method != "" || !ids[string(m.ID)] {
			continue
		}
		var res struct {
			Result struct {
				Thread struct {
					Turns []struct {
						Items []map[string]any `json:"items"`
					} `json:"turns"`
				} `json:"thread"`
			} `json:"result"`
		}
		if json.Unmarshal(l.Data, &res) != nil {
			continue
		}
		a.replaying = true
		for _, t := range res.Result.Thread.Turns {
			for _, it := range t.Items {
				d.item(a, it, true)
			}
		}
		a.replaying = false
		a.toolIdx = map[string]int{}
		return
	}
}

func (h *Hub) oldHelper(ctx context.Context, cur *hostd.Host, build string) (*hostd.Host, error) {
	key := cur.Name() + "\x00" + build
	h.mu.Lock()
	if h.oldHelpers == nil {
		h.oldHelpers = map[string]*hostd.Host{}
		h.oldDials = map[string]*sync.Mutex{}
	}
	dial := h.oldDials[key]
	if dial == nil {
		dial = &sync.Mutex{}
		h.oldDials[key] = dial
	}
	h.mu.Unlock()
	dial.Lock()
	defer dial.Unlock()
	h.mu.Lock()
	if old := h.oldHelpers[key]; old != nil {
		h.mu.Unlock()
		return old, nil
	}
	h.mu.Unlock()
	old, err := dialOldHelper(ctx, cur, build)
	if err != nil {
		return nil, err
	}
	h.mu.Lock()
	h.oldHelpers[key] = old
	h.mu.Unlock()
	return old, nil
}

var dialOldHelper = func(ctx context.Context, cur *hostd.Host, build string) (*hostd.Host, error) {
	return dialHelper(ctx, cur.Base, cur.Name(), build)
}

func dialHelper(ctx context.Context, b host.Host, name, build string) (*hostd.Host, error) {
	base, ok := b.(interface{ Command(string) []string })
	if !ok {
		return nil, errString("the host cannot run an older helper")
	}
	info, err := b.Info(ctx)
	if err != nil {
		return nil, err
	}
	dir := info.Data + "/switchboard/hostd/" + build
	exe := dir + "/switchboard-hostd"
	if _, err := b.Stat(ctx, exe); err != nil {
		return nil, err
	}
	dial := func(ctx context.Context) (io.ReadWriteCloser, error) {
		return startPipe(base.Command("exec " + host.Quote(exe) + " connect " + host.Quote(dir)))
	}
	old := hostd.NewHost(name, &noClose{b}, build, dial)
	old.Begin()
	if err := waitConnected(ctx, old); err != nil {
		old.Close()
		return nil, err
	}
	return old, nil
}

func (h *Hub) closeOldHelper(hh *hostd.Host) {
	h.mu.Lock()
	for k, old := range h.oldHelpers {
		if old == hh && hh.ProcCount() == 0 {
			delete(h.oldHelpers, k)
			h.mu.Unlock()
			hh.Close()
			return
		}
	}
	h.mu.Unlock()
}

type noClose struct{ host.Host }

func (noClose) Close() {}

func openTurn(drv driver, lines []hostd.LogLine) bool {
	open, known := false, true
	set := func(v bool) { open, known = v, true }
	prompts := map[string]bool{}
	var prev uint64
	for _, l := range lines {
		if l.Seq > prev+1 {
			known = false
		}
		prev = l.Seq
		var m struct {
			Type   string          `json:"type"`
			ID     json.RawMessage `json:"id"`
			Method string          `json:"method"`
			Result json.RawMessage `json:"result"`
		}
		if json.Unmarshal(l.Data, &m) != nil {
			continue
		}
		switch drv.(type) {
		case claudeDriver:
			switch {
			case l.In && m.Type == "user":
				set(true)
			case !l.In && m.Type == "result":
				set(false)
			}
		case *codexDriver:
			switch {
			case !l.In && m.Method == "turn/started":
				set(true)
			case !l.In && m.Method == "turn/completed":
				set(false)
			}
		case *geminiDriver:
			switch {
			case l.In && m.Method == "session/prompt":
				prompts[string(m.ID)] = true
				set(true)
			case !l.In && m.Method == "" && (prompts[string(m.ID)] || promptResult(m.Result)):
				set(false)
			}
		}
	}
	return open || !known
}

func lostPrompt(id string, upTo int) bool {
	n, err := strconv.Atoi(id)
	return err == nil && n <= upTo
}

func promptResult(raw json.RawMessage) bool {
	var r struct {
		StopReason string `json:"stopReason"`
	}
	return json.Unmarshal(raw, &r) == nil && r.StopReason != ""
}

func geminiAdoptLines(a *Agent, d *geminiDriver, lines []hostd.LogLine, read func([]byte), lostUpTo int) func([]byte) {
	prompts, load := map[string]bool{}, ""
	for _, l := range lines {
		var m struct {
			ID     json.RawMessage `json:"id"`
			Method string          `json:"method"`
		}
		if !l.In || json.Unmarshal(l.Data, &m) != nil {
			continue
		}
		switch m.Method {
		case "session/prompt":
			prompts[string(m.ID)] = true
		case "session/load":
			load = string(m.ID)
		}
	}
	if load != "" {
		a.mu.Lock()
		d.loading = true
		a.mu.Unlock()
	}
	return func(line []byte) {
		var m rpcMsg
		if json.Unmarshal(line, &m) == nil && m.Method == "" && len(m.ID) > 0 {
			id := string(m.ID)
			switch {
			case prompts[id] || lostPrompt(id, lostUpTo) && promptResult(m.Result):
				var err error
				if m.Error != nil {
					err = errors.New(m.Error.Message)
				}
				d.promptDone(a, m.Result, err)
				return
			case id == load:
				a.event(func() bool {
					d.flush(a)
					d.loading = false
					return true
				})
				return
			}
		}
		read(line)
	}
}

func (a *Agent) finishAdopt(p *proc, open bool, answered map[string]bool) (ended, ok bool) {
	a.mu.Lock()
	defer a.mu.Unlock()
	a.replaying, a.liveReplay = false, false
	ended = a.replayEnded && !open
	a.replayEnded = false
	if a.stopAsked {
		a.State, a.Activity, a.Pending = Ended, "", nil
		a.Meta.HostProc = ""
		return false, false
	}
	if open && a.State != NeedsYou {
		a.State, a.Activity = Working, "Thinking"
	}
	a.p, a.stopped = p, false
	a.Pending = slices.DeleteFunc(a.Pending, func(q *Pending) bool { return answered[q.ReqID] })
	if len(a.Pending) == 0 && a.State == NeedsYou {
		a.State, a.Activity = Working, "Thinking"
	}
	return ended, true
}

func (h *Hub) endWithoutHelper(on, ref string) error {
	build, id := hostd.SplitRef(ref)
	if build == "" {
		return errNoHelper
	}
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
	defer cancel()
	hh, err := dialHelper(ctx, hosts.get(on), on, build)
	if err != nil {
		if errors.Is(err, host.ErrOffline) || errors.Is(err, context.DeadlineExceeded) {
			return err
		}
		return fmt.Errorf("%w: %v", errNoHelper, err)
	}
	defer hh.Close()
	if err := hh.Forget(ctx, id); err != nil && !errors.Is(err, hostd.ErrGone) {
		return err
	}
	return nil
}
