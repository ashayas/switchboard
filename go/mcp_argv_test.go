package main

import (
	"encoding/json"
	"net/http"
	"os"
	"slices"
	"strings"
	"testing"
)

func cleanLaunch(t *testing.T, args []string) []string {
	t.Helper()
	if i := slices.Index(args, "--mcp-config"); i >= 0 && i+1 < len(args) {
		t.Cleanup(func() { os.Remove(args[i+1]) })
	}
	return args
}

func mcpConfigFile(t *testing.T, args []string) (string, string) {
	t.Helper()
	i := slices.Index(args, "--mcp-config")
	if i < 0 || i+1 >= len(args) {
		t.Fatalf("no --mcp-config in %q", args)
	}
	p := args[i+1]
	st, err := os.Stat(p)
	if err != nil {
		t.Fatalf("--mcp-config %q is not a file: %v", p, err)
	}
	if st.Mode().Perm() != 0o600 {
		t.Fatalf("the MCP config is %o, want 600", st.Mode().Perm())
	}
	b, _ := os.ReadFile(p)
	var cfg struct {
		Servers map[string]struct {
			URL string `json:"url"`
		} `json:"mcpServers"`
	}
	if err := json.Unmarshal(b, &cfg); err != nil {
		t.Fatal(err)
	}
	return p, cfg.Servers["switchboard"].URL
}

func TestToolServerURLsStayOutOfArgvAndTheConfigFileGoesOnFirstUse(t *testing.T) {
	h := newHub(nil, "")
	arthur := wallSession(t, h, Meta{Title: "Arthur Dent", Cwd: t.TempDir()})
	m := &mcpServer{hub: h, base: "http://x/mcp/", disp: "disp", tokens: map[string]*Agent{}, byAgent: map[*Agent]string{}}
	h.mcp = m

	for name, args := range map[string][]string{"session": cleanLaunch(t, h.sessionMCPArgs(arthur)), "dispatcher": cleanLaunch(t, h.dispatcherMCPArgs())} {
		if joined := strings.Join(args, " "); strings.Contains(joined, "http://x/mcp/") {
			t.Fatalf("the %s's tool server URL is in argv: %s", name, joined)
		}
		p, url := mcpConfigFile(t, args)
		if !strings.HasPrefix(url, "http://x/mcp/") {
			t.Fatalf("the %s's config file has url %q", name, url)
		}
		if r := rpc(t, m, strings.TrimPrefix(url, "http://x"), "tools/list", nil); len(toolNames(r)) == 0 {
			t.Fatalf("the %s's URL from the file does not answer: %v", name, r)
		}
		if _, err := os.Stat(p); !os.IsNotExist(err) {
			t.Fatalf("the %s's config file is still there after its first request", name)
		}
	}
}

func TestEachLaunchGetsAFreshTokenAndTheLastOneStopsWorking(t *testing.T) {
	h := newHub(nil, "")
	ford := wallSession(t, h, Meta{Title: "Ford Prefect", Cwd: t.TempDir()})
	m := &mcpServer{hub: h, base: "http://x/mcp/", disp: "disp", tokens: map[string]*Agent{}, byAgent: map[*Agent]string{}}
	h.mcp = m

	first := strings.TrimPrefix(h.sessionMCPURL(ford), "http://x")
	second := strings.TrimPrefix(h.sessionMCPURL(ford), "http://x")
	if first == second {
		t.Fatal("two launches got the same token")
	}
	if r := rpc(t, m, first, "tools/list", nil); r["status"] != http.StatusNotFound {
		t.Fatalf("the earlier launch's token still answers: %v", r)
	}
	if got := toolNames(rpc(t, m, second, "tools/list", nil)); len(got) == 0 {
		t.Fatal("the current launch's token does not answer")
	}

	_, d1 := mcpConfigFile(t, cleanLaunch(t, h.dispatcherMCPArgs()))
	_, d2 := mcpConfigFile(t, cleanLaunch(t, h.dispatcherMCPArgs()))
	if d1 == d2 {
		t.Fatal("two dispatcher launches got the same token")
	}
	if r := rpc(t, m, strings.TrimPrefix(d1, "http://x"), "tools/list", nil); r["status"] != http.StatusNotFound {
		t.Fatalf("the earlier dispatcher token still answers: %v", r)
	}
}
