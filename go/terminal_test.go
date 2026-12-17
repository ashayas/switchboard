package main

import (
	"strings"
	"testing"
	"time"

	"switchboard/host"
	"switchboard/hostd"
)

func TestSignInFixesAreCommandsThatReachTheHost(t *testing.T) {
	ct := host.NewDocker("ct", "", "box", "dev", "")
	hosts.put(hostd.NewHost("ct", ct, "", nil))
	hosts.put(host.NewSSH("ws", "cs.ws", []string{"-F", "/sb/ssh/config"}))
	t.Cleanup(func() { hosts.drop("ct"); hosts.drop("ws") })
	got := loginHint("Claude", "ct", "claude auth login", "claude auth login")
	if !strings.Contains(got, "docker exec -it -u dev box sh -l -c 'claude auth login'") || strings.Contains(got, "ssh") {
		t.Fatalf("container fix: %s", got)
	}
	got = loginHint("Claude", "ws", "claude auth login", "claude auth login")
	if !strings.Contains(got, "ssh -F /sb/ssh/config -t cs.ws 'claude auth login'") {
		t.Fatalf("hosted workspace fix: %s", got)
	}
}

func TestLoginHintUsesResolvedPath(t *testing.T) {
	hosts.put(host.NewSSH("magrathea", "magrathea", nil))
	key := "magrathea\x00\x00claude"
	binCache.Lock()
	binCache.m[key] = binCheck{path: "/Users/slartibartfast/.local/bin/claude", at: time.Now()}
	binCache.Unlock()
	t.Cleanup(func() {
		hosts.drop("magrathea")
		binCache.Lock()
		delete(binCache.m, key)
		binCache.Unlock()
	})
	got := loginHint("Claude", "magrathea", agentCommand("magrathea", nil, "claude", "auth login"), "claude auth login")
	if !strings.Contains(got, "'/Users/slartibartfast/.local/bin/claude auth login'") {
		t.Fatalf("hint: %s", got)
	}
}
