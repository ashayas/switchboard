package main

import (
	"bufio"
	"bytes"
	"encoding/json"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"time"
)

type io struct {
	in  *bufio.Scanner
	out *bufio.Writer
}

func (f *io) read() map[string]any {
	if !f.in.Scan() {
		os.Exit(0)
	}
	var m map[string]any
	_ = json.Unmarshal(f.in.Bytes(), &m)
	return m
}

func (f *io) write(v any) {
	b, _ := json.Marshal(v)
	f.out.Write(append(b, '\n'))
	f.out.Flush()
}

func (f *io) until(method string) map[string]any {
	for {
		if m := f.read(); m["method"] == method {
			return m
		}
	}
}

func main() {
	sc := bufio.NewScanner(os.Stdin)
	sc.Buffer(make([]byte, 0, 1<<20), 1<<24)
	f := &io{in: sc, out: bufio.NewWriter(os.Stdout)}
	switch filepath.Base(os.Args[0]) {
	case "codex":
		codex(f)
	default:
		claude(f)
	}
}

func toolServer(url string) string {
	if url == "" {
		return "no tool server"
	}
	body := `{"jsonrpc":"2.0","id":1,"method":"tools/list"}`
	c := http.Client{Timeout: 10 * time.Second}
	resp, err := c.Post(url, "application/json", bytes.NewBufferString(body))
	if err != nil {
		return "tool server unreachable"
	}
	defer resp.Body.Close()
	if resp.StatusCode != 200 {
		return fmt.Sprint("tool server status ", resp.StatusCode)
	}
	return "tool server ok"
}

func claudeToolURL() string {
	for i, a := range os.Args {
		if a == "--mcp-config" && i+1 < len(os.Args) {
			b, err := os.ReadFile(os.Args[i+1])
			if err != nil {
				return ""
			}
			var cfg struct {
				Servers map[string]struct {
					URL string `json:"url"`
				} `json:"mcpServers"`
			}
			_ = json.Unmarshal(b, &cfg)
			return cfg.Servers["switchboard"].URL
		}
	}
	return ""
}

func edit(n int) {
	_ = os.WriteFile("remote-edit.txt", []byte(fmt.Sprintf("edit %d on %s\n", n, hostname())), 0o644)
}

func hostname() string {
	h, _ := os.Hostname()
	return h
}

func claude(f *io) {
	f.write(map[string]any{"type": "system", "subtype": "init"})
	turn := 0
	for {
		m := f.read()
		if r, _ := m["request"].(map[string]any); m["type"] == "control_request" {
			resp := map[string]any{}
			if r["subtype"] == "initialize" {
				resp = map[string]any{"commands": []any{map[string]any{"name": "remote-only", "description": "A command on the host (project)"}},
					"models": []any{map[string]any{"value": "host-model"}}}
			}
			f.write(map[string]any{"type": "control_response", "response": map[string]any{"subtype": "success", "request_id": m["request_id"], "response": resp}})
			continue
		}
		if m["type"] != "user" {
			continue
		}
		turn++
		edit(turn)
		f.write(map[string]any{"type": "assistant", "message": map[string]any{"content": []any{
			map[string]any{"type": "tool_use", "id": fmt.Sprint("e", turn), "name": "Write", "input": map[string]any{"file_path": "remote-edit.txt", "content": "x"}}}}})
		f.write(map[string]any{"type": "user", "message": map[string]any{"content": []any{
			map[string]any{"type": "tool_result", "tool_use_id": fmt.Sprint("e", turn), "content": "ok"}}}})
		f.write(map[string]any{"type": "control_request", "request_id": fmt.Sprint("r", turn), "request": map[string]any{
			"subtype": "can_use_tool", "tool_name": "Bash", "input": map[string]any{"command": "make test"}}})
		var inner map[string]any
		for {
			resp := f.read()
			if resp["type"] == "control_response" {
				r, _ := resp["response"].(map[string]any)
				inner, _ = r["response"].(map[string]any)
				break
			}
		}
		f.write(map[string]any{"type": "assistant", "message": map[string]any{"content": []any{
			map[string]any{"type": "text", "text": fmt.Sprintf("decision %v on %s, %s", inner["behavior"], hostname(), toolServer(claudeToolURL()))}}}})
		f.write(map[string]any{"type": "result", "subtype": "success", "total_cost_usd": 0.25})
	}
}

func codex(f *io) {
	if len(os.Args) < 2 || os.Args[1] != "app-server" {
		os.Exit(2)
	}
	reply := func(m map[string]any, result any) { f.write(map[string]any{"id": m["id"], "result": result}) }
	url, sandbox := "", ""
	reply(f.until("initialize"), map[string]any{"userAgent": "fake"})
	for {
		m := f.read()
		switch m["method"] {
		case "account/read":
			reply(m, map[string]any{"account": map[string]any{"type": "chatgpt"}, "requiresOpenaiAuth": true})
		case "model/list":
			reply(m, map[string]any{"data": []any{map[string]any{"model": "host-codex", "isDefault": true}}})
		case "account/rateLimits/read":
			reply(m, map[string]any{"rateLimits": map[string]any{}})
		case "thread/start", "thread/resume":
			params, _ := m["params"].(map[string]any)
			sandbox, _ = params["sandbox"].(string)
			cfg, _ := params["config"].(map[string]any)
			servers, _ := cfg["mcp_servers"].(map[string]any)
			sb, _ := servers["switchboard"].(map[string]any)
			url, _ = sb["url"].(string)
			reply(m, map[string]any{"thread": map[string]any{"id": "th1"}})
		case "turn/start":
			reply(m, map[string]any{"turn": map[string]any{"id": "tu1", "status": "inProgress"}})
			note := func(method string, params map[string]any) {
				params["threadId"], params["turnId"] = "th1", "tu1"
				f.write(map[string]any{"method": method, "params": params})
			}
			note("turn/started", map[string]any{"turn": map[string]any{"id": "tu1"}})
			edit(1)
			f.write(map[string]any{"id": 0, "method": "item/commandExecution/requestApproval", "params": map[string]any{
				"threadId": "th1", "turnId": "tu1", "itemId": "c1", "command": "make test"}})
			var res map[string]any
			for {
				resp := f.read()
				if resp["method"] == nil && resp["id"] != nil {
					res, _ = resp["result"].(map[string]any)
					break
				}
			}
			text := strings.TrimSpace(fmt.Sprintf("decision %v on %s, %s, sandbox %s", res["decision"], hostname(), toolServer(url), sandbox))
			note("item/completed", map[string]any{"item": map[string]any{"type": "agentMessage", "id": "m1", "text": text}})
			note("turn/completed", map[string]any{"turn": map[string]any{"id": "tu1", "status": "completed"}})
		}
	}
}
