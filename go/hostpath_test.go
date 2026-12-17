package main

import (
	"bytes"
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"switchboard/host"
)

func TestHostPathsAreComparedAsPOSIXPaths(t *testing.T) {
	for _, c := range []struct {
		dir, p string
		in     bool
		rel    string
	}{
		{"/srv/app", "/srv/app/src/x.go", true, "src/x.go"},
		{"/srv/app", "/srv/app", true, "."},
		{"/srv/app", "/srv/application/x", false, ""},
		{"/srv/app", "/srv/app/../etc/passwd", false, ""},
		{"/", "/etc", true, "etc"},
	} {
		rel, ok := relOn("box", c.dir, c.p)
		if ok != c.in || rel != c.rel {
			t.Errorf("relOn(%q, %q) = %q %v", c.dir, c.p, rel, ok)
		}
		if withinOn("box", c.dir, c.p) != c.in {
			t.Errorf("withinOn(%q, %q) != %v", c.dir, c.p, c.in)
		}
	}
}

func TestARepoPairsHostSideIsCleanedWhenSaved(t *testing.T) {
	_, read := reposEditor([]RepoMap{{Local: "~/code/app", Remote: "/home/me/app/"}, {Local: "~/code/b", Remote: "~/b/"}, {}})
	got, err := read()
	if err != nil {
		t.Fatal(err)
	}
	if len(got) != 2 || got[0].Remote != "/home/me/app" || got[1].Remote != "~/b" {
		t.Fatalf("saved pairs %+v", got)
	}
	if _, read := reposEditor([]RepoMap{{Local: "~/code/app"}}); read != nil {
		if _, err := read(); err == nil {
			t.Fatal("a pair with no folder on the host was saved")
		}
	}
}

func TestAnOriginSentToAHostCarriesNoCredentials(t *testing.T) {
	for in, want := range map[string]string{
		"https://x-access-token:ghp_abc@github.com/o/r.git": "https://github.com/o/r.git",
		"https://ghp_abc@github.com/o/r.git":                "https://github.com/o/r.git",
		"http://user:pat@gitlab.example/o/r":                "http://gitlab.example/o/r",
		"ssh://git:secret@host.example/o/r.git":             "ssh://git@host.example/o/r.git",
		"git@github.com:o/r.git":                            "git@github.com:o/r.git",
		"https://github.com/o/r.git":                        "https://github.com/o/r.git",
	} {
		if got := originWithoutSecrets(in); got != want {
			t.Errorf("%s: got %s, want %s", in, got, want)
		}
	}
}

type loginEnvHost struct {
	host.Local
	name string
	env  []string
}

func (l *loginEnvHost) Name() string      { return l.name }
func (l *loginEnvHost) IsLocal() bool     { return false }
func (l *loginEnvHost) State() host.State { return host.Connected }
func (l *loginEnvHost) Info(context.Context) (host.Info, error) {
	return host.Info{OS: "linux", Home: "/home/u", Env: l.env}, nil
}

func TestClaudesFolderOnAHostFollowsItsLoginEnvironment(t *testing.T) {
	hosts.put(&loginEnvHost{name: "envbox", env: []string{"CLAUDE_CONFIG_DIR=/home/u/.claude-2"}})
	t.Cleanup(func() { hosts.drop("envbox") })
	h := newHub(nil, "")
	if got := claudeConfigDir(h, Meta{Host: "envbox"}); got != "/home/u/.claude-2" {
		t.Fatalf("claude's folder on the host: %q", got)
	}
}

type countingHost struct {
	host.Local
	appended int
}

func (c *countingHost) Append(ctx context.Context, path string, data []byte) error {
	c.appended += len(data)
	return c.Local.Append(ctx, path, data)
}

func TestAnInterruptedHelperUploadCarriesOnWhereItStopped(t *testing.T) {
	data := make([]byte, 5<<20+123)
	for i := range data {
		data[i] = byte(i * 7)
	}
	path := filepath.Join(t.TempDir(), "switchboard-hostd")
	if err := os.WriteFile(path+".part", data[:3<<20], 0o600); err != nil {
		t.Fatal(err)
	}
	h := &countingHost{}
	if err := uploadResumable(context.Background(), h, path, data, 1<<20); err != nil {
		t.Fatal(err)
	}
	got, _ := os.ReadFile(path)
	if !bytes.Equal(got, data) {
		t.Fatalf("the helper arrived as %d bytes", len(got))
	}
	if h.appended != len(data)-3<<20 {
		t.Fatalf("sent %d bytes again, want only the %d left", h.appended, len(data)-3<<20)
	}
	if st, err := os.Stat(path); err != nil || st.Mode().Perm() != 0o755 {
		t.Fatalf("the helper is not executable: %v", err)
	}
}

func TestSendingARepoToARelativeFolderIsRefused(t *testing.T) {
	h := newHub(map[string]string{}, "")
	err := h.SendRepo("vm", t.TempDir(), "code/app")
	if err == nil || !strings.Contains(err.Error(), "full path") {
		t.Fatalf("err %v", err)
	}
}
