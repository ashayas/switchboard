package main

import (
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

func TestAPresetFindsItsWorkspaceHostAndKeepsOtherHostsBlocks(t *testing.T) {
	c := HostConfig{Name: "cs", Preset: "codespaces", Workspace: "fluffy-tribble"}
	entries := "Host *\n  User x\nHost cs.fluffy-tribble.main\n  HostName localhost\n"
	if got := presetAlias(c, entries); got != "cs.fluffy-tribble.main" {
		t.Fatalf("alias %q", got)
	}
	blocks := presetBlocks("# Written\nInclude x\n\n# switchboard host a\nHost a1\n# end a\n\n# switchboard host b\nHost b1\n  Port 2\n# end b\n")
	if blocks["a"] != "Host a1" || blocks["b"] != "Host b1\n  Port 2" {
		t.Fatalf("blocks %q", blocks)
	}
}

func TestAStoppedWorkspaceIsNamedInTheConnectError(t *testing.T) {
	if got := codespaceState([]byte(`[{"name":"fluffy","state":"Shutdown"},{"name":"other","state":"Available"}]`), "fluffy"); got != "the Codespace is shutdown" {
		t.Fatalf("codespace %q", got)
	}
	if got := codespaceState([]byte(`[{"name":"other","state":"Available"}]`), "other"); got != "" {
		t.Fatalf("running codespace %q", got)
	}
	if got := coderState([]byte(`[{"name":"dev","latest_build":{"status":"stopped"}}]`), "dev"); got != "the Coder workspace is stopped" {
		t.Fatalf("coder %q", got)
	}
	if got := coderState([]byte(`[]`), "dev"); got != "there is no Coder workspace named dev" {
		t.Fatalf("missing %q", got)
	}
}

func TestAWorkspacesOwnSSHEntriesComeBeforeTheUsersHostStar(t *testing.T) {
	if _, err := exec.LookPath("ssh"); err != nil {
		t.Skip("no ssh")
	}
	dir := t.TempDir()
	user := filepath.Join(dir, "user_config")
	_ = os.WriteFile(user, []byte("Host *\n  User someone\n  ServerAliveInterval 7\n"), 0o600)
	cfg := filepath.Join(dir, "config")
	_ = os.WriteFile(cfg, []byte(presetConfigText(user, map[string]string{"cs": "Host cs.x\n  User codespace\n  HostName 127.0.0.1"})), 0o600)
	out, err := exec.Command("ssh", "-G", "-F", cfg, "cs.x").Output()
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(out), "\nuser codespace\n") {
		t.Fatal("the user's Host * won over the workspace's own user")
	}
	if !strings.Contains(string(out), "\nserveraliveinterval 7\n") {
		t.Fatal("the user's own settings were dropped")
	}
}

func TestACoderWildcardEntryNamesTheWorkspace(t *testing.T) {
	c := HostConfig{Name: "cd", Preset: "coder", Workspace: "dev"}
	entries := "Host coder.*\n  ProxyCommand coder ssh --stdio %h\nHost *\n  User x\n"
	if got := presetAlias(c, entries); got != "coder.dev" {
		t.Fatalf("alias %q", got)
	}
}

func TestACoderHostConnectsOnlyToTheWorkspaceItNames(t *testing.T) {
	entries := "Host coder.api-v2\n  HostName x\nHost coder.api\n  HostName y\nHost coder.web\n  HostName z\n"
	if got := presetAlias(HostConfig{Preset: "coder", Workspace: "api"}, entries); got != "coder.api" {
		t.Fatalf("workspace api went to %q", got)
	}
	if got := presetAlias(HostConfig{Preset: "coder", Workspace: "gone"}, entries); got != "" {
		t.Fatalf("a workspace with no entry went to %q", got)
	}
}

func TestIdleCloseZeroMeansNeverOnEveryHost(t *testing.T) {
	c := HostConfig{Preset: "codespaces"}
	if got := idleShown(c); got != "20" {
		t.Fatalf("a preset host's field shows %q, not its 20 minute default", got)
	}
	c.IdleMinutes = idleField("0")
	if c.idleMinutes() != 0 || idleShown(c) != "0" {
		t.Fatalf("0 on a preset host closes after %d minutes", c.idleMinutes())
	}
	c.IdleMinutes = idleField("45")
	if c.idleMinutes() != 45 {
		t.Fatalf("45 became %d", c.idleMinutes())
	}
	if p := (HostConfig{Kind: "ssh"}); idleShown(p) != "0" || p.idleMinutes() != 0 {
		t.Fatal("a plain host shows idle close")
	}
}

func TestAWorkspaceIsWokenQuietlyThroughThisMachinesShell(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("the fake gh is a sh script")
	}
	bin := t.TempDir()
	log := filepath.Join(bin, "log")
	fake := "#!/bin/sh\necho \"$@\" >> " + log + "\necho noise\nexit 1\n"
	if err := os.WriteFile(filepath.Join(bin, "gh"), []byte(fake), 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", bin+":"+os.Getenv("PATH"))
	out, err := exec.Command("/bin/sh", "-c", presetWake(HostConfig{Preset: "codespaces", Workspace: "fluffy-tribble"})).CombinedOutput()
	if err != nil || len(out) != 0 {
		t.Fatalf("the wake failed or spoke: %q %v", out, err)
	}
	if got, _ := os.ReadFile(log); string(got) != "api -X POST /user/codespaces/fluffy-tribble/start\n" {
		t.Fatalf("gh ran with %q", got)
	}
}
