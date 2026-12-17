package main

import (
	"slices"
	"strings"
	"time"
)

const maxDraftSave = 32 << 10

type Draft struct {
	Text   string
	Images []Image
}

func (d Draft) empty() bool { return strings.TrimSpace(d.Text) == "" && len(d.Images) == 0 }

func (d Draft) clone() Draft { return Draft{Text: d.Text, Images: slices.Clone(d.Images)} }

func capDraft(s string) string {
	if len(s) <= maxDraftSave {
		return s
	}
	return strings.ToValidUTF8(s[:maxDraftSave], "")
}

func (h *Hub) Draft(a *Agent) Draft {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.drafts[a].clone()
}

func (h *Hub) SetDraft(a *Agent, d Draft) {
	h.mu.Lock()
	if a != h.Dispatcher && !slices.Contains(h.agents, a) {
		h.mu.Unlock()
		return
	}
	old := h.drafts[a].Text
	if d.empty() {
		delete(h.drafts, a)
	} else {
		if h.drafts == nil {
			h.drafts = map[*Agent]Draft{}
		}
		h.drafts[a] = d.clone()
	}
	h.mu.Unlock()
	h.saveDraftsSoon(old, d)
}

func (h *Hub) BarDraft() Draft {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.barDraft.clone()
}

func (h *Hub) SetBarDraft(d Draft) {
	h.mu.Lock()
	old := h.barDraft.Text
	h.barDraft = Draft{}
	if !d.empty() {
		h.barDraft = d.clone()
	}
	h.mu.Unlock()
	h.saveDraftsSoon(old, d)
}

func (h *Hub) saveDraftsSoon(old string, d Draft) {
	if d.empty() {
		d.Text = ""
	}
	if old == d.Text || h.path == "" {
		return
	}
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.draftSave == nil {
		h.draftSave = time.AfterFunc(time.Second, func() {
			h.mu.Lock()
			h.draftSave = nil
			h.mu.Unlock()
			h.save()
		})
	}
}

func savedDraft(d Draft) string {
	if d.empty() {
		return ""
	}
	return capDraft(d.Text)
}
