package main

import (
	"slices"
	"strings"
)

const withdrawnAskReason = "Withdrawn: the user already answered this in the session. Carry on without mentioning it."

func asksAbout(ask []Question, title string, asked []Question) bool {
	text := strings.ToLower(questionText(ask))
	if t := strings.ToLower(strings.TrimSpace(title)); t != "" && strings.Contains(text, t) {
		return true
	}
	for _, q := range asked {
		if s := strings.ToLower(strings.TrimSpace(q.Question)); s != "" && strings.Contains(text, s) {
			return true
		}
	}
	return false
}

func questionText(qs []Question) string {
	var parts []string
	for _, q := range qs {
		parts = append(parts, q.Header, q.Question)
		for _, o := range q.Options {
			parts = append(parts, o.Label, o.Description)
		}
	}
	return strings.Join(parts, "\n")
}

func (h *Hub) linkDispatcherAsk(ask *Pending) {
	d := h.Dispatcher
	var concerns []*Pending
	for _, a := range h.Agents() {
		if a == d {
			continue
		}
		s := a.Snapshot()
		for _, q := range s.Pending {
			if len(q.Questions) > 0 && asksAbout(ask.Questions, s.Meta.Title, q.Questions) {
				concerns = append(concerns, q)
			}
		}
	}
	d.mu.Lock()
	ask.concerns = concerns
	d.mu.Unlock()
}

func (h *Hub) withdrawAsksAbout(answered *Pending) {
	d := h.Dispatcher
	if d == nil {
		return
	}
	d.mu.Lock()
	var stale []string
	for _, p := range d.Pending {
		if slices.Contains(p.concerns, answered) {
			stale = append(stale, p.ReqID)
		}
	}
	d.mu.Unlock()
	for _, id := range stale {
		d.Withdraw(id)
	}
}
