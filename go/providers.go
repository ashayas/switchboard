package main

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"time"
)

var providers = []string{"claude", "codex", "gemini"}

func providerName(p string) string {
	switch p {
	case "codex":
		return "Codex"
	case "gemini":
		return "Gemini"
	}
	return "Claude"
}

func providerOf(m Meta) string {
	if m.Provider == "" {
		return "claude"
	}
	return m.Provider
}

func driverFor(p string) driver {
	switch p {
	case "codex":
		return &codexDriver{}
	case "gemini":
		return &geminiDriver{}
	}
	return claudeDriver{}
}

func (h *Hub) bin(provider string) string {
	if provider == "" {
		provider = "claude"
	}
	if b := h.bins[provider]; b != "" {
		return b
	}
	b, err := exec.LookPath(provider)
	if err == nil {
		return b
	}
	if provider == "claude" {
		if home, err := os.UserHomeDir(); err == nil {
			if b, err := exec.LookPath(filepath.Join(home, ".local", "bin", "claude")); err == nil {
				return b
			}
		}
	}
	return provider
}

func installCommand(provider, goos string) string {
	switch provider {
	case "codex":
		switch goos {
		case "darwin":
			return "brew install --cask codex"
		case "windows":
			return `powershell -ExecutionPolicy ByPass -c "irm https://chatgpt.com/codex/install.ps1 | iex"`
		}
		return "curl -fsSL https://chatgpt.com/codex/install.sh | CODEX_NON_INTERACTIVE=1 sh"
	case "gemini":
		if goos == "darwin" {
			return "brew install gemini-cli"
		}
		return "npm install -g @google/gemini-cli"
	}
	if goos == "windows" {
		return "irm https://claude.ai/install.ps1 | iex"
	}
	return "curl -fsSL https://claude.ai/install.sh | bash"
}

func checkBin(h *Hub, provider string) error {
	if provider == "" {
		provider = "claude"
	}
	b := h.bin(provider)
	if _, err := exec.LookPath(b); err != nil {
		return fmt.Errorf("%s is not installed: %s is not on PATH. Install it with `%s` in a terminal, then send again", providerName(provider), provider, installCommand(provider, runtime.GOOS))
	}
	return nil
}

func firstInstalled(installed func(string) bool) string {
	for _, p := range providers {
		if installed(p) {
			return p
		}
	}
	return ""
}

func (h *Hub) installedHere(p string) bool { return checkBin(h, p) == nil }

func (h *Hub) agentsHere() []string {
	var out []string
	for _, p := range providers {
		if h.installedHere(p) {
			out = append(out, p)
		}
	}
	return out
}

func (h *Hub) watchAgents() {
	last := strings.Join(h.agentsHere(), ",")
	for i := 0; ; i++ {
		time.Sleep(5 * time.Second)
		h.scripts.poll()
		h.scripts.pollReposOnce()
		if i%6 == 0 && h.dispatcherHost() != "" {
			go h.checkDispatcher()
		}
		now := strings.Join(h.agentsHere(), ",")
		if now == last {
			continue
		}
		last = now
		if h.dispatcherHost() == "" {
			_ = h.pickDispatcher()
		}
		go h.loadClaudeModels()
		go h.loadCodexModels()
		h.Dispatcher.changed()
		h.each(func(v *View) { v.s.Update(v.fillEmptyAgents) })
	}
}
