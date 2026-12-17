package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"strconv"
	"switchboard/host"
	"sync"
	"sync/atomic"
	"time"
)

type proc struct {
	hp       host.Proc
	stderr   interface{ String() string }
	done     chan struct{}
	lost     bool
	reaped   bool
	on       string
	ready    chan struct{}
	muted    atomic.Bool
	dmu      sync.Mutex
	deferred [][]byte

	rmu    sync.Mutex
	nextID int
	waits  map[string]chan rpcMsg
	rpcTag bool
}

type rpcError struct {
	Code    int    `json:"code"`
	Message string `json:"message"`
}

type rpcMsg struct {
	ID     json.RawMessage `json:"id,omitempty"`
	Method string          `json:"method,omitempty"`
	Params json.RawMessage `json:"params,omitempty"`
	Result json.RawMessage `json:"result,omitempty"`
	Error  *rpcError       `json:"error,omitempty"`
}

var errExited = errors.New("the process exited")

type stderrOf struct{ hp host.Proc }

func (s stderrOf) String() string { return s.hp.Stderr() }

func startProc(a *Agent, bin string, args []string, onLine func(p *proc, line []byte)) (*proc, error) {
	a.mu.Lock()
	m := a.Meta
	a.mu.Unlock()
	h := a.hub.hostFor(m.Host)
	if !h.IsLocal() && a.hub.quitting.Load() {
		return nil, errQuitting
	}
	p := &proc{done: make(chan struct{}), waits: map[string]chan rpcMsg{}, on: m.Host, ready: make(chan struct{})}
	hp, err := h.Start(host.Spec{Argv: append([]string{bin}, args...), Dir: m.Cwd, Env: a.hub.sessionEnv(m),
		Low: a != a.hub.Dispatcher && a.hub.Settings().lowOn(m.Host), Key: m.ID, Note: a.hub.mcpToken(a)}, func(line []byte) {
		if line == nil {
			gapNote(a)
			return
		}
		onLine(p, line)
	})
	if err != nil {
		return nil, fmt.Errorf("start %s: %w", bin, err)
	}
	p.hp, p.stderr = hp, stderrOf{hp}
	close(p.ready)
	if ref, ok := hp.(interface{ Ref() string }); ok {
		a.mu.Lock()
		a.Meta.HostProc = ref.Ref()
		a.mu.Unlock()
		go a.hub.save()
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
	}()
	return p, nil
}

func (p *proc) writeJSON(v any) error {
	b, err := json.Marshal(v)
	if err != nil {
		return err
	}
	if p.muted.Load() {
		p.dmu.Lock()
		p.deferred = append(p.deferred, b)
		p.dmu.Unlock()
		return nil
	}
	if p.ready != nil {
		select {
		case <-p.ready:
		case <-p.done:
			return errExited
		}
	}
	if p.hp == nil {
		return errExited
	}
	return p.hp.Write(append(b, '\n'))
}

func (p *proc) closeInput() {
	if p.hp != nil {
		_ = p.hp.CloseInput()
	}
}

func (p *proc) stop() {
	p.closeInput()
	go func() {
		select {
		case <-p.done:
		case <-time.After(3 * time.Second):
			if p.hp != nil {
				p.hp.Kill()
			}
		}
	}()
}

func (p *proc) envelope(m map[string]any) map[string]any {
	if p.rpcTag {
		m["jsonrpc"] = "2.0"
	}
	return m
}

func (p *proc) call(method string, params any, timeout time.Duration) (json.RawMessage, error) {
	quit := make(chan struct{})
	defer close(quit)
	p.rmu.Lock()
	p.nextID++
	id := p.nextID
	ch := make(chan rpcMsg, 1)
	p.waits[strconv.Itoa(id)] = ch
	p.rmu.Unlock()
	if err := p.writeJSON(p.envelope(map[string]any{"id": id, "method": method, "params": params})); err != nil {
		return nil, err
	}
	select {
	case m := <-ch:
		if m.Error != nil {
			return nil, fmt.Errorf("%s: %s", method, m.Error.Message)
		}
		return m.Result, nil
	case <-p.done:
		return nil, fmt.Errorf("%s: %w", method, errExited)
	case <-connectedFor(p.on, timeout, p.done, quit):
		return nil, fmt.Errorf("%s: no answer after %s", method, timeout)
	}
}

func (p *proc) notify(method string, params any) error {
	return p.writeJSON(p.envelope(map[string]any{"method": method, "params": params}))
}

func (p *proc) reply(id json.RawMessage, result any) error {
	return p.writeJSON(p.envelope(map[string]any{"id": id, "result": result}))
}

func (p *proc) replyError(id json.RawMessage, msg string) error {
	return p.writeJSON(p.envelope(map[string]any{"id": id, "error": rpcError{Code: -32601, Message: msg}}))
}

func (p *proc) route(line []byte) (rpcMsg, bool) {
	var m rpcMsg
	if json.Unmarshal(line, &m) != nil {
		return m, false
	}
	if m.Method == "" && len(m.ID) > 0 {
		key := string(m.ID)
		if s, err := strconv.Unquote(key); err == nil {
			key = s
		}
		p.rmu.Lock()
		ch := p.waits[key]
		delete(p.waits, key)
		p.rmu.Unlock()
		if ch != nil {
			ch <- m
		}
		return m, false
	}
	return m, m.Method != ""
}

func connectedFor(on string, d time.Duration, stop, quit <-chan struct{}) <-chan time.Time {
	if on == "" {
		return time.After(d)
	}
	ch := make(chan time.Time, 1)
	go func() {
		const step = 250 * time.Millisecond
		var spent time.Duration
		t := time.NewTicker(step)
		defer t.Stop()
		for spent < d {
			select {
			case <-stop:
				return
			case <-quit:
				return
			case <-t.C:
				if hostState(on) == host.Connected {
					spent += step
				}
			}
		}
		ch <- time.Now()
	}()
	return ch
}

func (p *proc) unansweredReplies(answered map[string]bool) [][]byte {
	p.dmu.Lock()
	list := p.deferred
	p.deferred = nil
	p.dmu.Unlock()
	var out [][]byte
	for _, b := range list {
		if id := replyID(b); id != "" && !answered[id] {
			out = append(out, b)
		}
	}
	return out
}

func replyID(b []byte) string {
	var m map[string]any
	if json.Unmarshal(b, &m) != nil {
		return ""
	}
	if r, _ := m["response"].(map[string]any); m["type"] == "control_response" {
		id, _ := r["request_id"].(string)
		return id
	}
	if id, ok := m["id"]; ok && m["method"] == nil {
		raw, _ := json.Marshal(id)
		return string(raw)
	}
	return ""
}
