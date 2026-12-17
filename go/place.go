package main

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"switchboard/host"
)

func localFolder(raw string) (string, error) {
	if raw == "" {
		return "", errors.New("folder is required: an absolute path or ~/path")
	}
	dir := expandHome(raw)
	if !filepath.IsAbs(dir) {
		return "", fmt.Errorf("folder %s is not an absolute path or ~/path", raw)
	}
	return dir, nil
}

func (h *Hub) startFolder(on, raw string) (string, error) {
	if raw == "" {
		return "", errors.New("folder is required: an absolute path or ~/path")
	}
	if on == "" {
		dir, err := localFolder(raw)
		if err != nil {
			return "", err
		}
		if st, err := os.Stat(dir); err != nil || !st.IsDir() {
			return "", fmt.Errorf("folder %s does not exist", dir)
		}
		return dir, nil
	}
	if err := h.hostReady(on); err != nil {
		return "", err
	}
	hh := hosts.get(on)
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	isDir := func(p string) bool {
		st, err := hh.Stat(ctx, p)
		return err == nil && st.Dir
	}
	if t, ok := h.Settings().translateFolder(on, expandHome(raw)); ok {
		t = remoteHome(on, t)
		if real, ok := hostReal(on, t); ok {
			t = real
		}
		if isDir(t) {
			return t, nil
		}
		return "", fmt.Errorf("%s maps to %s on %s, which does not exist there", raw, t, on)
	}
	dir := remoteHome(on, raw)
	if real, ok := hostReal(on, dir); ok {
		dir = real
	}
	if !isDir(dir) {
		if st, err := os.Stat(expandHome(raw)); err == nil && st.IsDir() {
			return "", fmt.Errorf("%s is a folder on "+here+" and the repo is not on %s; add it to the host's repos in Settings > Hosts, or send the repo there first", raw, on)
		}
		return "", fmt.Errorf("folder %s does not exist on %s", dir, on)
	}
	return dir, nil
}

func (h *Hub) hostReady(on string) error {
	if on == "" {
		return nil
	}
	if _, ok := h.Settings().host(on); !ok {
		return fmt.Errorf("there is no host named %q; list_hosts shows the hosts", on)
	}
	if err := h.wakeIdle(on); err != nil {
		return fmt.Errorf("host %s: %v", on, err)
	}
	hh := hosts.get(on)
	if hh.State() != host.Connected {
		why := "it is unreachable"
		if e, ok := hh.(interface{ LastError() string }); ok && e.LastError() != "" {
			why += ": " + e.LastError()
		}
		return fmt.Errorf("host %s: %s", on, why)
	}
	return nil
}

type binCheck struct {
	path string
	at   time.Time
}

var binCache = struct {
	sync.Mutex
	m map[string]binCheck
}{m: map[string]binCheck{}}

func whichOn(on string, env []string, name string) (string, error) {
	key := on + "\x00" + strings.Join(env, "\x00") + "\x00" + name
	binCache.Lock()
	c, ok := binCache.m[key]
	binCache.Unlock()
	if ok && time.Since(c.at) < time.Minute {
		return c.path, nil
	}
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	script := `command -v "$1"`
	if name == "claude" {
		script = `command -v claude || { [ -x "$HOME/.local/bin/claude" ] && echo "$HOME/.local/bin/claude"; }`
	}
	out, err := host.Output(ctx, hosts.get(on), host.Cmd{Argv: []string{"sh", "-c", script, "sh", name}, Env: env})
	path := strings.TrimSpace(string(out))
	var exit *host.ExitError
	if errors.As(err, &exit) {
		path, err = "", nil
	}
	if err != nil {
		return "", err
	}
	binCache.Lock()
	binCache.m[key] = binCheck{path: path, at: time.Now()}
	binCache.Unlock()
	return path, nil
}

func checkBinOn(h *Hub, on, account, provider string) error {
	if on == "" {
		return checkBin(h, provider)
	}
	if provider == "" {
		provider = "claude"
	}
	p, err := agentOn(h, on, account, provider)
	if err != nil {
		return err
	}
	if p == "" {
		ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
		defer cancel()
		info, _ := hosts.get(on).Info(ctx)
		return fmt.Errorf("%s is not installed on %s: %s is not on its login PATH. Install it there with `%s`, then try again", providerName(provider), on, provider, installCommand(provider, info.OS))
	}
	return nil
}

func agentCommand(on string, env []string, name, args string) string {
	bin := name
	if on != "" {
		if p, err := whichOn(on, env, name); err == nil && p != "" {
			bin = host.Quote(p)
		}
	}
	return envPrefix(env) + bin + " " + args
}

func agentOn(h *Hub, on, account, provider string) (string, error) {
	if err := h.hostReady(on); err != nil {
		return "", err
	}
	p, err := whichOn(on, h.Settings().accountEnv(on, account), provider)
	if err != nil {
		return "", fmt.Errorf("could not reach %s to look for %s: %v", on, providerName(provider), err)
	}
	return p, nil
}

func loginHint(agent, on, remote, local string) string {
	if on == "" {
		return agent + " is not logged in. Run `" + local + "` in a terminal, then send again."
	}
	return agent + " is not logged in on " + on + ". Run `" + terminal(on, remote) + "` in a terminal, then send again."
}

func terminal(on, script string) string {
	if t, ok := hosts.get(on).(interface{ Terminal(string) string }); ok {
		return t.Terminal(script)
	}
	argv := []string{"ssh", "-t", on}
	if script != "" {
		argv = append(argv, host.RemoteCommand(script))
	}
	return host.Line(argv)
}

func reachable(a *Agent) error {
	m := a.Snapshot().Meta
	if m.Host == "" || hostState(m.Host) == host.Connected {
		return nil
	}
	return fmt.Errorf("%s runs on %s, which is unreachable right now; try again when it is back, or send a message, which waits until then", m.Title, m.Host)
}

var signedIn = struct {
	sync.Mutex
	m map[string]time.Time
}{m: map[string]time.Time{}}

func claudeSignedIn(h *Hub, m Meta) error {
	if m.Host == "" {
		return nil
	}
	env := h.Settings().accountEnv(m.Host, m.Account)
	key := m.Host + "\x00" + strings.Join(env, "\x00")
	signedIn.Lock()
	at, ok := signedIn.m[key]
	signedIn.Unlock()
	if ok && time.Since(at) < 5*time.Minute {
		return nil
	}
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	r, err := hosts.get(m.Host).Run(ctx, host.Cmd{Argv: []string{"claude", "auth", "status"}, Env: env})
	if err != nil {
		return nil
	}
	if r.Code != 0 {
		return errors.New(loginHint("Claude", m.Host, agentCommand(m.Host, env, "claude", "auth login"), "claude auth login"))
	}
	signedIn.Lock()
	signedIn.m[key] = time.Now()
	signedIn.Unlock()
	return nil
}

func hostReal(on, p string) (string, bool) {
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	r, err := hosts.get(on).RealPath(ctx, p)
	if err != nil || r == "" {
		return "", false
	}
	return r, true
}
