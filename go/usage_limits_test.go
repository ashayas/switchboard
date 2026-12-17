package main

import (
	"os"
	"path/filepath"
	"runtime"
	"testing"
	"time"
)

func TestListHostsGivesEachAccountItsUsageOrUnknown(t *testing.T) {
	h := newHub(nil, "")
	h.UpdateSettings(func(s *Settings) {
		s.Accounts = []Account{{Name: "work", Env: map[string]string{"CLAUDE_CONFIG_DIR": "~/.claude-work"}}}
	})
	soon, past := time.Now().Add(time.Hour), time.Now().Add(-time.Minute)
	h.setLimits(accountKey(Meta{Provider: "claude", Account: "work"}), func(l *Limits) {
		l.Five, l.HasFive, l.FiveResets = 80, true, soon
		l.Week, l.HasWeek, l.WeekResets = 30, true, past
	})
	accounts, _ := h.hostRows()[0]["accounts"].([]map[string]any)
	if len(accounts) != 2 || accounts[0]["name"] != "default" || accounts[1]["name"] != "work" {
		t.Fatalf("accounts %v", accounts)
	}
	if u := accounts[0]["usage"].(map[string]any)["claude"]; u != "unknown" {
		t.Fatalf("an account with no reading shows %v", u)
	}
	work, _ := accounts[1]["usage"].(map[string]any)["claude"].(map[string]any)
	if work["five_hour_used_percent"] != 80.0 || work["five_hour_resets"] != soon.Format(time.RFC3339) || work["read"] == nil {
		t.Fatalf("work's five-hour window %v", work)
	}
	if work["weekly_used_percent"] != 0 || work["weekly_resets"] != nil {
		t.Fatalf("a weekly window past its reset shows %v", work)
	}
}

func TestUsageReadingsSurviveARestart(t *testing.T) {
	state := filepath.Join(settledDir(t), "state.json")
	h := newHub(nil, state)
	h.setLimits("codex", func(l *Limits) { l.Week, l.HasWeek = 55, true })
	h.save()
	if l := newHub(nil, state).Limits()["codex"]; !l.HasWeek || l.Week != 55 || l.Read.IsZero() {
		t.Fatalf("after a restart %+v", l)
	}
}

func TestCodexLimitsAreReadWithoutATurn(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("the fake codex is a sh script")
	}
	dir := t.TempDir()
	fake := filepath.Join(dir, "codex")
	script := `#!/bin/sh
while read -r line; do
  case "$line" in
    *'"id":2'*) echo '{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":42,"windowDurationMins":300},"secondary":{"usedPercent":7,"windowDurationMins":10080}}}}' ;;
    *'"id":1'*) echo '{"id":1,"result":{}}' ;;
  esac
done
`
	if err := os.WriteFile(fake, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	h := newHub(map[string]string{"codex": fake}, "")
	h.readCodexLimits("")
	l, ok := h.Limits()["codex"]
	if !ok || l.Five != 42 || l.Week != 7 {
		t.Fatalf("codex limits %+v %v", l, ok)
	}
}
