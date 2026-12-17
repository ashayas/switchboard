package main

import (
	"context"
	"encoding/json"
	"errors"
	"sort"
	"strings"
	"switchboard/host"
	"time"
	"unicode"
)

type slashCmd struct {
	Name        string `json:"name"`
	Description string `json:"description"`
	Hint        string `json:"argumentHint"`
}

type claudeInit struct {
	Commands []slashCmd `json:"commands"`
	Models   []struct {
		Value string `json:"value"`
	} `json:"models"`
}

func (h *Hub) oneShot(on string, env []string, argv []string, dir string, lines []string, timeout time.Duration, pick func([]byte) bool) ([]byte, error) {
	got := make(chan []byte, 1)
	p, err := h.hostFor(on).Start(host.Spec{Argv: argv, Dir: dir, Env: env}, func(line []byte) {
		if pick(line) {
			select {
			case got <- append([]byte(nil), line...):
			default:
			}
		}
	})
	if err != nil {
		return nil, err
	}
	defer func() {
		_ = p.CloseInput()
		p.Kill()
	}()
	for _, l := range lines {
		if err := p.Write([]byte(l + "\n")); err != nil {
			return nil, err
		}
	}
	select {
	case b := <-got:
		return b, nil
	case <-p.Done():
		select {
		case b := <-got:
			return b, nil
		default:
		}
		return nil, errors.New(argv[0] + " exited without answering")
	case <-time.After(timeout):
		return nil, context.DeadlineExceeded
	}
}

type claudeInitReply struct {
	Type     string `json:"type"`
	Response struct {
		RequestID string     `json:"request_id"`
		Response  claudeInit `json:"response"`
	} `json:"response"`
}

func (h *Hub) claudeInitialize(on string, env []string, dir string) (*claudeInit, error) {
	req, _ := json.Marshal(map[string]any{"type": "control_request", "request_id": "commands", "request": map[string]any{"subtype": "initialize"}})
	line, err := h.oneShot(on, env, []string{h.binFor(on, "claude"), "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"},
		dir, []string{string(req)}, 30*time.Second, func(b []byte) bool {
			var m claudeInitReply
			return json.Unmarshal(b, &m) == nil && m.Type == "control_response" && m.Response.RequestID == "commands"
		})
	if err != nil {
		return nil, err
	}
	var m claudeInitReply
	_ = json.Unmarshal(line, &m)
	return &m.Response.Response, nil
}

func (h *Hub) commands(on, account, provider, dir string) []slashCmd {
	if provider != "" && provider != "claude" {
		return nil
	}
	env := h.Settings().accountEnv(on, account)
	key := on + "\x00" + strings.Join(env, "\x00") + "\x00" + dir
	h.mu.Lock()
	cached, ok := h.cmds[key]
	h.mu.Unlock()
	if ok {
		return cached
	}
	info, err := h.claudeInitialize(on, env, dir)
	if err != nil {
		return nil
	}
	cmds := info.Commands
	h.mu.Lock()
	if h.cmds == nil {
		h.cmds = map[string][]slashCmd{}
	}
	h.cmds[key] = cmds
	h.mu.Unlock()
	return cmds
}

func slashToken(value string, caret int) (string, bool) {
	r := []rune(value)
	if caret < 0 || caret > len(r) {
		caret = len(r)
	}
	if caret == 0 || r[0] != '/' {
		return "", false
	}
	for _, c := range r[:caret] {
		if unicode.IsSpace(c) {
			return "", false
		}
	}
	return string(r[1:caret]), true
}

func rankCommands(cmds []slashCmd, q string) []slashCmd {
	q = strings.ToLower(q)
	type hit struct {
		c     slashCmd
		score int
	}
	var hits []hit
	for _, c := range cmds {
		if strings.HasPrefix(c.Name, "_") || strings.HasPrefix(c.Description, "(removed)") || strings.HasSuffix(c.Description, "sessions only)") {
			continue
		}
		name := strings.ToLower(c.Name)
		_, short, _ := strings.Cut(name, ":")
		score := -1
		switch {
		case q == "" || strings.HasPrefix(name, q):
			score = 0
		case short != "" && strings.HasPrefix(short, q):
			score = 1
		case strings.Contains(name, q):
			score = 2
		}
		if score >= 0 {
			hits = append(hits, hit{c, score})
		}
	}
	sort.SliceStable(hits, func(i, j int) bool {
		if hits[i].score != hits[j].score {
			return hits[i].score < hits[j].score
		}
		if a, b := cmdGroup(hits[i].c), cmdGroup(hits[j].c); a != b {
			return a < b
		}
		return hits[i].c.Name < hits[j].c.Name
	})
	var out []slashCmd
	for i := 0; i < len(hits) && i < 8; i++ {
		out = append(out, hits[i].c)
	}
	return out
}

func cmdGroup(c slashCmd) int {
	switch {
	case strings.HasSuffix(c.Description, "(user)") || strings.HasSuffix(c.Description, "(project)"):
		return 0
	case strings.Contains(c.Name, ":"):
		return 1
	}
	return 2
}
