package main

import (
	"os"
	"path/filepath"
	"testing"
)

func TestProjectRules(t *testing.T) {
	path := filepath.Join(t.TempDir(), ".claude", "settings.local.json")
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	os.WriteFile(path, []byte(`{"model":"opus","permissions":{"allow":["Read"],"deny":["Bash(rm:*)"]}}`), 0o644)
	p := &Pending{CanAlways: true, Suggestions: []any{
		map[string]any{"type": "addRules", "behavior": "allow", "rules": []any{map[string]any{"toolName": "Bash", "ruleContent": "npm test"}, map[string]any{"toolName": "Read"}}},
		map[string]any{"type": "addDirectories", "directories": []any{"/tmp/x"}},
		map[string]any{"type": "setMode", "mode": "acceptEdits"},
	}}
	allow, dirs := projectRules(p)
	if err := addProjectRules(path, allow, dirs); err != nil {
		t.Fatal(err)
	}
	b, _ := os.ReadFile(path)
	want := `{
  "model": "opus",
  "permissions": {
    "additionalDirectories": [
      "/tmp/x"
    ],
    "allow": [
      "Read",
      "Bash(npm test)"
    ],
    "deny": [
      "Bash(rm:*)"
    ]
  }
}
`
	if string(b) != want {
		t.Fatalf("got\n%s", b)
	}
}
