package main

import (
	"maps"
	"os"
	"path/filepath"
	"testing"
)

func TestClaudeHistoryIsReadFromTheAccountsConfigFolder(t *testing.T) {
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("CLAUDE_CONFIG_DIR", filepath.Join(home, ".claude-own"))
	h := newHub(nil, "")
	h.UpdateSettings(func(s *Settings) {
		s.Accounts = []Account{{Name: "work", Env: map[string]string{"CLAUDE_CONFIG_DIR": "~/.claude-work"}}}
	})
	if got := claudeConfigDir(h, Meta{}); got != filepath.Join(home, ".claude-own") {
		t.Fatalf("Switchboard's own CLAUDE_CONFIG_DIR: %s", got)
	}
	if got := claudeConfigDir(h, Meta{Account: "work"}); got != filepath.Join(home, ".claude-work") {
		t.Fatalf("account folder: %s", got)
	}
	t.Setenv("CLAUDE_CONFIG_DIR", "")
	if got := claudeConfigDir(h, Meta{}); got != filepath.Join(home, ".claude") {
		t.Fatalf("default folder: %s", got)
	}
	cwd := t.TempDir()
	a := wallSession(t, h, Meta{Title: "work", Cwd: cwd, Account: "work"})
	dir := claudeProjectDirIn(filepath.Join(home, ".claude-work"), realPath(cwd))
	_ = os.MkdirAll(dir, 0o755)
	_ = os.WriteFile(filepath.Join(dir, a.Meta.ID+".jsonl"), []byte(`{"type":"user","message":{"role":"user","content":"from work"}}`+"\n"), 0o644)
	claudeDriver{}.history(a)
	if u := userTexts(a.Snapshot()); len(u) == 0 || u[len(u)-1] != "from work" {
		t.Fatalf("history %q", u)
	}
	if accountKey(Meta{Account: "work"}) == accountKey(Meta{}) {
		t.Fatal("two accounts share one limits row")
	}
}

func TestAnAccountRefusesTokens(t *testing.T) {
	for _, a := range []Account{
		{Name: "x", Env: map[string]string{"ANTHROPIC_API_KEY": "abc"}},
		{Name: "x", Env: map[string]string{"FOO": "sk-ant-oat01-abc"}},
		{Name: "", Env: map[string]string{"CLAUDE_CONFIG_DIR": "~/.c"}},
	} {
		if checkAccount(a) == nil {
			t.Errorf("accepted %+v", a)
		}
	}
	if err := checkAccount(Account{Name: "work", Env: map[string]string{"CLAUDE_CONFIG_DIR": "~/.claude-work", "CODEX_HOME": "/home/u/.codex-2"}}); err != nil {
		t.Fatal(err)
	}
}

func TestAnAccountsHomeRelativeFolderReachesTheAgentExpanded(t *testing.T) {
	home := t.TempDir()
	t.Setenv("HOME", home)
	h := newHub(nil, "")
	h.UpdateSettings(func(s *Settings) {
		s.Accounts = []Account{{Name: "work", Env: map[string]string{"CLAUDE_CONFIG_DIR": "~/.claude-work"}}}
	})
	env := h.sessionEnv(Meta{Account: "work"})
	if len(env) != 1 || env[0] != "CLAUDE_CONFIG_DIR="+filepath.Join(home, ".claude-work") {
		t.Fatalf("env %q", env)
	}
}

func TestALongConfigFolderIsNotTakenForAToken(t *testing.T) {
	for _, dir := range []string{"/Users/philip/Library/ClaudeAccounts/work", "/home/philip/accounts/claude-config-work", "~/a/very/long/folder/name/for/claude/work"} {
		if err := checkAccount(Account{Name: "work", Env: map[string]string{"CLAUDE_CONFIG_DIR": dir}}); err != nil {
			t.Errorf("%s: %v", dir, err)
		}
	}
	if err := checkAccount(Account{Name: "work", Env: map[string]string{"CLAUDE_CONFIG_DIR": "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGH"}}); err == nil {
		t.Error("a 44 character token was taken")
	}
}

func TestTheAccountEditorTurnsItsFieldsIntoVariables(t *testing.T) {
	_, read := accountsEditor([]Account{
		{Name: "work", Env: map[string]string{"CLAUDE_CONFIG_DIR": "~/.claude-work", "PATH": "/opt/bin:/usr/bin"}},
		{},
	}, "")
	got, err := read()
	if err != nil {
		t.Fatal(err)
	}
	want := map[string]string{"CLAUDE_CONFIG_DIR": "~/.claude-work", "PATH": "/opt/bin:/usr/bin"}
	if len(got) != 1 || got[0].Name != "work" || !maps.Equal(got[0].Env, want) {
		t.Fatalf("accounts %+v", got)
	}
	for _, bad := range [][]Account{
		{{Env: map[string]string{"CODEX_HOME": "~/.codex-2"}}},
		{{Name: "a"}, {Name: "a"}},
		{{Name: "x", Env: map[string]string{"FOO": "sk-ant-oat01-abc"}}},
	} {
		if _, read := accountsEditor(bad, ""); read != nil {
			if _, err := read(); err == nil {
				t.Errorf("accepted %+v", bad)
			}
		}
	}
}

func TestUsageSkipsAgentsAnAccountDoesNotCover(t *testing.T) {
	t.Setenv("HOME", t.TempDir())
	h := newHub(nil, "")
	h.UpdateSettings(func(s *Settings) {
		s.Accounts = []Account{{Name: "work2", Env: map[string]string{"CLAUDE_CONFIG_DIR": "~/.claude-work2"}}}
	})
	for _, k := range []string{"codex", "claude", "claude@/work2", "codex@/work2"} {
		h.setLimits(k, func(l *Limits) { l.HasWeek, l.Week = true, 10 })
	}
	got := h.Limits()
	if _, ok := got["codex@/work2"]; ok {
		t.Fatal("work2 sets only the Claude folder but shows Codex usage")
	}
	for _, k := range []string{"codex", "claude", "claude@/work2"} {
		if _, ok := got[k]; !ok {
			t.Fatalf("%s is missing", k)
		}
	}
	rows := h.accountRooms("", "codex")
	if len(rows) != 2 || rows[1].room != -1 {
		t.Fatalf("picker rooms %+v", rows)
	}
}
