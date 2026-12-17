package main

import (
	"slices"

	"switchboard/platform"
)

var notifyEvents = []struct{ key, label, help string }{
	{"need", "A session needs you", "It asks a question or wants permission."},
	{"done", "A session finishes its turn", ""},
	{"fail", "A session fails", ""},
	{"goal", "A goal finishes", ""},
}

func (h *Hub) notifyOS(event string, a *Agent, what string) {
	if !platform.HasNotifications || slices.Contains(h.Settings().NotifyOff, event) {
		return
	}
	title := a.Snapshot().Meta.Title
	if a == h.Dispatcher {
		title = "Dispatcher"
	}
	title, what, ok := h.scripts.notifyFilter(event, a, title, what)
	if !ok {
		return
	}
	h.postOS(title, what)
}

func (h *Hub) postOS(title, body string) {
	h.mu.Lock()
	var v *View
	for x := range h.views {
		if x.native {
			v = x
		}
	}
	h.mu.Unlock()
	if v == nil {
		return
	}
	v.s.Update(func() {
		if !v.s.Focused() {
			platform.Notify(title, body)
		}
	})
}
