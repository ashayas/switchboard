package main

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log"
	"strings"
	"sync"
	"time"

	"switchboard/host"
)

const (
	cloudActiveEvery = 15 * time.Second
	cloudIdleEvery   = 2 * time.Minute
)

type cloudSession struct {
	Status      string `json:"status"`
	LastEventAt string `json:"last_event_at"`
	Summary     struct {
		StatusDetail string `json:"status_detail"`
		NeedsAction  string `json:"needs_action"`
	} `json:"summary"`
}

type cloudPrompt struct {
	ToolUseID string `json:"tool_use_id"`
	ToolName  string `json:"tool_name"`
}

type cloudAnswer struct {
	Status     string           `json:"status"`
	Reason     string           `json:"reason"`
	Message    string           `json:"message"`
	Session    *cloudSession    `json:"session"`
	Waiting    []cloudPrompt    `json:"waiting_connectors"`
	Entries    []map[string]any `json:"entries"`
	NextCursor string           `json:"next_cursor"`
}

type cloudRead struct {
	session *cloudSession
	waiting []cloudPrompt
	entries []map[string]any
	fresh   bool
	err     error
}

type cloudTool struct {
	id, name string
	input    map[string]any
}

func parseCloudAnswer(line []byte) (cloudAnswer, error) {
	var m struct {
		Response struct {
			Subtype  string      `json:"subtype"`
			Error    string      `json:"error"`
			Response cloudAnswer `json:"response"`
		} `json:"response"`
	}
	if err := json.Unmarshal(line, &m); err != nil {
		return cloudAnswer{}, fmt.Errorf("claude answered something Switchboard cannot read: %w", err)
	}
	r := m.Response
	if r.Subtype != "success" {
		return cloudAnswer{}, errors.New(host.Redact(cmp.Or(r.Error, "claude refused the request")))
	}
	if r.Response.Status != "ok" {
		return cloudAnswer{}, errors.New(host.Redact(cmp.Or(r.Response.Message, r.Response.Reason, "claude did not read the cloud session")))
	}
	return r.Response, nil
}

type claudeCtl struct {
	p    host.Proc
	mu   sync.Mutex
	wait map[string]chan []byte
}

func (h *Hub) openClaudeCtl(account string) (*claudeCtl, error) {
	c := &claudeCtl{wait: map[string]chan []byte{}}
	argv := []string{h.bin("claude"), "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--strict-mcp-config"}
	p, err := h.hostFor("").Start(host.Spec{Argv: argv, Env: h.Settings().accountEnv("", account)}, c.line)
	if err != nil {
		return nil, err
	}
	c.p = p
	if _, err := c.ask(map[string]any{"subtype": "initialize"}); err != nil {
		c.close()
		return nil, err
	}
	return c, nil
}

func (c *claudeCtl) line(b []byte) {
	var m struct {
		Type     string `json:"type"`
		Response struct {
			RequestID string `json:"request_id"`
		} `json:"response"`
	}
	if json.Unmarshal(b, &m) != nil || m.Type != "control_response" {
		return
	}
	c.mu.Lock()
	ch := c.wait[m.Response.RequestID]
	delete(c.wait, m.Response.RequestID)
	c.mu.Unlock()
	if ch != nil {
		ch <- append([]byte(nil), b...)
	}
}

func (c *claudeCtl) ask(req map[string]any) ([]byte, error) {
	id := newID()
	ch := make(chan []byte, 1)
	c.mu.Lock()
	c.wait[id] = ch
	c.mu.Unlock()
	line, _ := json.Marshal(map[string]any{"type": "control_request", "request_id": id, "request": req})
	if err := c.p.Write(append(line, '\n')); err != nil {
		return nil, err
	}
	select {
	case b := <-ch:
		return b, nil
	case <-c.p.Done():
		return nil, fmt.Errorf("claude exited without answering: %s", lastLine(c.p.Stderr()))
	case <-time.After(time.Minute):
		return nil, context.DeadlineExceeded
	}
}

func (c *claudeCtl) close() {
	_ = c.p.CloseInput()
	c.p.Kill()
}

func (c *claudeCtl) session(id string) (cloudAnswer, error) {
	b, err := c.ask(map[string]any{"subtype": "get_cloud_session", "session_id": id})
	if err != nil {
		return cloudAnswer{}, err
	}
	r, err := parseCloudAnswer(b)
	if err == nil && r.Session == nil {
		err = errors.New("claude gave no status for the session; update Claude Code")
	}
	return r, err
}

func (c *claudeCtl) transcript(id string) ([]map[string]any, error) {
	var all []map[string]any
	cursor := ""
	for {
		req := map[string]any{"subtype": "get_cloud_session_transcript", "session_id": id, "limit": 1000}
		if cursor != "" {
			req["cursor"] = cursor
		}
		b, err := c.ask(req)
		if err != nil {
			return nil, err
		}
		r, err := parseCloudAnswer(b)
		if err != nil {
			return nil, err
		}
		all = append(all, r.Entries...)
		if r.NextCursor == "" || r.NextCursor == cursor {
			return all, nil
		}
		cursor = r.NextCursor
	}
}

func (h *Hub) readClaudeClouds(account string, list []*Agent) {
	c, err := h.openClaudeCtl(account)
	if err != nil {
		for _, a := range list {
			h.applyCloudRead(a, cloudRead{err: err})
		}
		return
	}
	defer c.close()
	for _, a := range list {
		id := a.Snapshot().Meta.Cloud.ID
		var r cloudRead
		s, err := c.session(id)
		if err != nil {
			h.applyCloudRead(a, cloudRead{err: err})
			continue
		}
		r.session, r.waiting = s.Session, s.Waiting
		if s.Session.LastEventAt == "" || s.Session.LastEventAt != a.cloudSeenAt() {
			r.entries, r.err = c.transcript(id)
			r.fresh = r.err == nil
		}
		h.applyCloudRead(a, r)
	}
}

func (a *Agent) cloudSeenAt() string {
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.cloudAt
}

func (h *Hub) applyCloudRead(a *Agent, r cloudRead) {
	ev := a.applyClaudeCloud(r, time.Now())
	a.changed()
	s := a.Snapshot()
	switch ev {
	case cloudNeeds:
		h.alert(a)
	case cloudFinished:
		h.each(func(v *View) { v.cue(a, cueDone) })
		h.notifyOS("done", a, "Done")
		h.report(a, "finished its turn in "+cloudName(s.Meta.Cloud.Kind))
	case cloudFailed:
		h.notifyOS("fail", a, "Failed: "+oneLine(s.Err))
		h.report(a, "failed in "+cloudName(s.Meta.Cloud.Kind)+": "+oneLine(s.Err))
	}
	if ev != cloudQuiet && s.Meta.Cloud.Done && s.Meta.Cloud.Want != "" {
		go h.checkCloud(a)
	}
	if ev != cloudQuiet || r.fresh {
		go h.save()
	}
}

type cloudEvent int

const (
	cloudQuiet cloudEvent = iota
	cloudNeeds
	cloudFinished
	cloudFailed
)

func (a *Agent) applyClaudeCloud(r cloudRead, now time.Time) cloudEvent {
	a.mu.Lock()
	defer a.mu.Unlock()
	c := a.Meta.Cloud
	if r.err != nil {
		c.Unread = r.err.Error()
		log.Printf("cloud %s: %v", a.Meta.Title, r.err)
	} else {
		c.Unread = ""
	}
	if r.fresh {
		a.replayCloud(r.entries)
		a.cloudAt = r.session.LastEventAt
	}
	if r.session == nil {
		return cloudQuiet
	}
	was := c.Status
	st := cmp.Or(r.session.Status, "idle")
	c.Status = st
	c.Done = st == "idle" || st == "failed" || st == "archived"
	working := a.State == Working
	a.Pending = nil
	switch st {
	case "requires_action":
		p := a.cloudPending(r.waiting, r.session.Summary.NeedsAction)
		a.Pending = []*Pending{p}
		a.State = NeedsYou
		a.Activity = strings.TrimSpace("Wants to run " + p.Tool)
		if len(p.Questions) > 0 {
			a.Activity = "Has a question"
		}
		if c.Asked == p.ReqID {
			return cloudQuiet
		}
		c.Asked = p.ReqID
		return cloudNeeds
	case "running", "pending":
		a.State = Working
		if !working {
			a.TurnFrom = now
		}
		if a.Activity == "" || !working && !r.fresh {
			a.Activity = "Thinking"
		}
		c.Asked = ""
		return cloudQuiet
	case "failed":
		a.State, a.Activity = Failed, ""
		a.Err = cmp.Or(r.session.Summary.StatusDetail, "The cloud session failed.")
		if was == "failed" {
			return cloudQuiet
		}
		return cloudFailed
	case "archived":
		a.State, a.Activity = Ended, ""
		return cloudQuiet
	}
	a.State, a.Activity = Done, ""
	c.Asked = ""
	if was == "running" || was == "pending" || was == "requires_action" {
		return cloudFinished
	}
	return cloudQuiet
}

func (a *Agent) restoreCloud() {
	switch a.Meta.Cloud.Status {
	case "running", "pending", "requires_action":
		a.State, a.Activity = Working, "Reading the cloud session"
	case "failed":
		a.State, a.Err = Failed, "The cloud session failed."
	case "archived":
		a.State = Ended
	default:
		a.State = Done
	}
}

func (a *Agent) replayCloud(entries []map[string]any) {
	if a.cloudSeen == nil {
		a.Entries, a.toolIdx, a.widgets = nil, map[string]int{}, nil
		a.cloudOpen, a.cloudEcho = nil, nil
		a.cloudSeen = map[string]bool{}
		a.addEntry(Entry{Kind: EntryNote, Text: "Handed off to " + cloudName(a.Meta.Cloud.Kind) + ": " + a.Meta.Cloud.URL})
	}
	a.replaying = true
	defer func() { a.replaying = false }()
	for _, m := range entries {
		if id, _ := m["uuid"].(string); id != "" {
			if a.cloudSeen[id] {
				continue
			}
			a.cloudSeen[id] = true
		}
		if side, _ := m["isSidechain"].(bool); side {
			continue
		}
		a.trackCloudTools(m)
		if a.cloudEchoed(m) {
			continue
		}
		n := len(a.Entries)
		claudeReplayLine(a, m)
		if at, ok := lineTime(m); ok {
			for i := n; i < len(a.Entries); i++ {
				a.Entries[i].At = at
			}
		}
	}
}

func (a *Agent) trackCloudTools(m map[string]any) {
	msg, _ := m["message"].(map[string]any)
	blocks, _ := msg["content"].([]any)
	for _, b := range blocks {
		blk, _ := b.(map[string]any)
		switch blk["type"] {
		case "tool_use":
			id, _ := blk["id"].(string)
			name, _ := blk["name"].(string)
			input, _ := blk["input"].(map[string]any)
			a.cloudOpen = append(a.cloudOpen, cloudTool{id, name, input})
		case "tool_result":
			id, _ := blk["tool_use_id"].(string)
			for i, t := range a.cloudOpen {
				if t.id == id {
					a.cloudOpen = append(a.cloudOpen[:i:i], a.cloudOpen[i+1:]...)
					break
				}
			}
		}
	}
}

func (a *Agent) cloudEchoed(m map[string]any) bool {
	if m["type"] != "user" || len(a.cloudEcho) == 0 {
		return false
	}
	msg, _ := m["message"].(map[string]any)
	t, ok := msg["content"].(string)
	if !ok || strings.TrimSpace(t) != strings.TrimSpace(a.cloudEcho[0]) {
		return false
	}
	a.cloudEcho = a.cloudEcho[1:]
	return true
}

func (a *Agent) cloudPending(waiting []cloudPrompt, needs string) *Pending {
	var t *cloudTool
	for i := range a.cloudOpen {
		for _, w := range waiting {
			if a.cloudOpen[i].id == w.ToolUseID {
				t = &a.cloudOpen[i]
			}
		}
	}
	if t == nil && len(a.cloudOpen) > 0 {
		t = &a.cloudOpen[len(a.cloudOpen)-1]
	}
	if t == nil {
		return &Pending{ReqID: "cloud:" + needs, Summary: oneLine(needs)}
	}
	p := &Pending{ReqID: "cloud:" + t.id, Tool: t.name, Input: t.input, Summary: cloudToolSummary(t.name, t.input)}
	if t.name == "AskUserQuestion" {
		p.Questions = claudeQuestions(t.input)
	}
	return p
}

func cloudToolSummary(name string, input map[string]any) string {
	if s := claudeSummary(name, input); s != "" || len(input) == 0 {
		return s
	}
	b, _ := json.Marshal(input)
	return clip(string(b), 160)
}
