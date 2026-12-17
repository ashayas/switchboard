package main

import (
	"encoding/json"
	"sync"
	"time"
)

var staticModels = map[string][]string{
	"claude": {"fable", "opus", "sonnet", "haiku"},
	"gemini": {"auto", "gemini-3.1-pro-preview", "gemini-3-flash-preview", "gemini-2.5-pro"},
}

type codexModel struct {
	Model   string
	Efforts []string
	Default bool
}

var (
	codexModelsMu sync.Mutex
	codexModels   []codexModel
)

func (h *Hub) models(provider string) []string {
	if provider == "codex" {
		codexModelsMu.Lock()
		defer codexModelsMu.Unlock()
		var names []string
		for _, m := range codexModels {
			names = append(names, m.Model)
		}
		return names
	}
	if provider == "" || provider == "claude" {
		h.mu.Lock()
		defer h.mu.Unlock()
		if h.claudeModels != nil {
			return h.claudeModels
		}
		return staticModels["claude"]
	}
	return staticModels[provider]
}

func (h *Hub) modelsOn(on, provider string) []string {
	if on != "" {
		h.mu.Lock()
		names, ok := h.hostModels[on][cmpOr(provider, "claude")]
		h.mu.Unlock()
		if ok {
			return names
		}
	}
	return h.models(provider)
}

func cmpOr(a, b string) string {
	if a != "" {
		return a
	}
	return b
}

func (h *Hub) setHostModels(on, provider string, names []string) {
	h.mu.Lock()
	if h.hostModels == nil {
		h.hostModels = map[string]map[string][]string{}
	}
	if h.hostModels[on] == nil {
		h.hostModels[on] = map[string][]string{}
	}
	h.hostModels[on][provider] = names
	h.mu.Unlock()
}

func (h *Hub) loadHostModels(on string) {
	if p, _ := whichOn(on, nil, "claude"); p != "" {
		if names := h.claudeModelNames(on); names != nil {
			h.setHostModels(on, "claude", names)
		}
	}
	if p, _ := whichOn(on, nil, "codex"); p != "" {
		if models := h.codexModelList(on); models != nil {
			var names []string
			for _, m := range models {
				names = append(names, m.Model)
			}
			h.setHostModels(on, "codex", names)
		}
	}
}

func (h *Hub) claudeModelNames(on string) []string {
	info, err := h.claudeInitialize(on, nil, "")
	if err != nil {
		return nil
	}
	var names []string
	for _, m := range info.Models {
		// The picker adds its own Default entry.
		if m.Value != "" && m.Value != "default" {
			names = append(names, m.Value)
		}
	}
	return names
}

func (h *Hub) loadClaudeModels() {
	if checkBin(h, "claude") != nil {
		return
	}
	names := h.claudeModelNames("")
	if names == nil {
		return
	}
	h.mu.Lock()
	h.claudeModels = names
	h.mu.Unlock()
}

type codexListReply struct {
	ID     json.RawMessage `json:"id"`
	Result struct {
		Data []struct {
			Model   string `json:"model"`
			Default bool   `json:"isDefault"`
			Efforts []struct {
				Effort string `json:"reasoningEffort"`
			} `json:"supportedReasoningEfforts"`
		} `json:"data"`
	} `json:"result"`
}

func (h *Hub) codexModelList(on string) []codexModel {
	line, err := h.oneShot(on, nil, []string{h.binFor(on, "codex"), "app-server"}, "", []string{
		`{"id":1,"method":"initialize","params":{"clientInfo":{"name":"switchboard","version":"0.1"}}}`,
		`{"method":"initialized"}`,
		`{"id":2,"method":"model/list","params":{}}`,
	}, 20*time.Second, func(b []byte) bool {
		var m codexListReply
		return json.Unmarshal(b, &m) == nil && string(m.ID) == "2"
	})
	if err != nil {
		return nil
	}
	var m codexListReply
	_ = json.Unmarshal(line, &m)
	var models []codexModel
	for _, d := range m.Result.Data {
		cm := codexModel{Model: d.Model, Default: d.Default}
		for _, e := range d.Efforts {
			cm.Efforts = append(cm.Efforts, e.Effort)
		}
		models = append(models, cm)
	}
	return models
}

func (h *Hub) loadCodexModels() {
	if checkBin(h, "codex") != nil {
		return
	}
	if models := h.codexModelList(""); models != nil {
		codexModelsMu.Lock()
		codexModels = models
		codexModelsMu.Unlock()
	}
}
