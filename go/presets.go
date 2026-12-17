package main

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log"
	"maps"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"switchboard/host"
	"switchboard/platform"
)

const presetIdle = 20

var presetMu sync.Mutex

func sshConfigPath() (string, error) {
	base, err := platform.DataDir()
	if err != nil {
		return "", err
	}
	dir := filepath.Join(base, "switchboard", "ssh")
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return "", err
	}
	return filepath.Join(dir, "config"), nil
}

func presetConfig(ctx context.Context, c HostConfig) (alias, config string, err error) {
	var entries []byte
	switch c.Preset {
	case "codespaces":
		entries, err = exec.CommandContext(ctx, "gh", "codespace", "ssh", "--config", "-c", c.Workspace).Output()
		if err != nil {
			return "", "", fmt.Errorf("gh codespace ssh --config: %s", exitText(err))
		}
	case "coder":
		tmp, terr := os.CreateTemp("", "switchboard-coder-*")
		if terr != nil {
			return "", "", terr
		}
		tmp.Close()
		defer os.Remove(tmp.Name())
		out, cerr := exec.CommandContext(ctx, "coder", "config-ssh", "--yes", "--ssh-config-file", tmp.Name()).CombinedOutput()
		if cerr != nil {
			return "", "", fmt.Errorf("coder config-ssh: %s", strings.TrimSpace(string(out)))
		}
		entries, err = os.ReadFile(tmp.Name())
		if err != nil {
			return "", "", err
		}
	default:
		return "", "", fmt.Errorf("unknown preset %q", c.Preset)
	}
	alias = presetAlias(c, string(entries))
	if alias == "" {
		return "", "", fmt.Errorf("%s printed no ssh entry for %s", c.Preset, c.Workspace)
	}
	config, err = sshConfigPath()
	if err != nil {
		return "", "", err
	}
	presetMu.Lock()
	defer presetMu.Unlock()
	old, _ := os.ReadFile(config)
	blocks := presetBlocks(string(old))
	blocks[c.Name] = string(entries)
	home, _ := os.UserHomeDir()
	if err := os.WriteFile(config, []byte(presetConfigText(filepath.Join(home, ".ssh", "config"), blocks)), 0o600); err != nil {
		return "", "", err
	}
	return alias, config, nil
}

func presetBlocks(s string) map[string]string {
	out := map[string]string{}
	sc := bufio.NewScanner(strings.NewReader(s))
	name, body := "", []string{}
	for sc.Scan() {
		line := sc.Text()
		switch {
		case strings.HasPrefix(line, "# switchboard host "):
			name, body = strings.TrimPrefix(line, "# switchboard host "), nil
		case name != "" && line == "# end "+name:
			out[name] = strings.Join(body, "\n")
			name = ""
		case name != "":
			body = append(body, line)
		}
	}
	return out
}

func presetAlias(c HostConfig, entries string) string {
	var hosts []string
	for _, line := range strings.Split(entries, "\n") {
		f := strings.Fields(strings.TrimSpace(line))
		if len(f) < 2 || !strings.EqualFold(f[0], "Host") {
			continue
		}
		switch p := f[1]; {
		case !strings.ContainsAny(p, "*?"):
			hosts = append(hosts, p)
		case p != "*" && strings.Count(p, "*") == 1 && !strings.Contains(p, "?"):
			hosts = append(hosts, strings.Replace(p, "*", c.Workspace, 1))
		}
	}
	for _, h := range hosts {
		if slices.Contains(strings.Split(h, "."), c.Workspace) {
			return h
		}
	}
	if c.Preset == "codespaces" && len(hosts) == 1 {
		return hosts[0]
	}
	return ""
}

func presetWake(c HostConfig) string {
	switch c.Preset {
	case "codespaces":
		return quietly("gh", "api", "-X", "POST", "/user/codespaces/"+c.Workspace+"/start")
	case "coder":
		return quietly("coder", "start", "--yes", c.Workspace)
	}
	return ""
}

var cmdSafe = regexp.MustCompile(`^[A-Za-z0-9._/-]+$`)

func quietly(argv ...string) string {
	if runtime.GOOS != "windows" {
		return host.Join(argv) + " >/dev/null 2>&1; true"
	}
	for _, a := range argv {
		if !cmdSafe.MatchString(a) {
			return ""
		}
	}
	return strings.Join(argv, " ") + " >NUL 2>&1 & exit /b 0"
}

func exitText(err error) string {
	var exit *exec.ExitError
	if errors.As(err, &exit) && len(exit.Stderr) > 0 {
		return strings.TrimSpace(string(exit.Stderr))
	}
	return err.Error()
}

func (h *Hub) makePresetHost(c HostConfig) (host.Host, error) {
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
	defer cancel()
	alias, config, err := presetConfig(ctx, c)
	if err != nil {
		return nil, err
	}
	s := host.NewSSH(c.Name, alias, []string{"-F", config})
	s.Wake = wakeCommand(c)
	s.Explain = func() string { return presetState(c) }
	return h.withHelper(s, c), nil
}

func idleShown(c HostConfig) string {
	return strconv.Itoa(c.idleMinutes())
}

func idleField(text string) int {
	n, _ := strconv.Atoi(strings.TrimSpace(text))
	if n <= 0 {
		return -1
	}
	return n
}

func (c HostConfig) idleMinutes() int {
	if c.IdleMinutes != 0 {
		return max(c.IdleMinutes, 0)
	}
	if c.Preset != "" {
		return presetIdle
	}
	return 0
}

func (h *Hub) watchIdleHosts() {
	busy := map[string]time.Time{}
	for range time.Tick(time.Minute) {
		now := time.Now()
		for _, a := range h.Agents() {
			if s := a.Snapshot(); a.holdsSlot() || s.State == Background {
				busy[s.Meta.Host] = now
			}
		}
		for _, c := range h.Settings().Hosts {
			mins := c.idleMinutes()
			if mins == 0 || hostState(c.Name) != host.Connected {
				continue
			}
			last, ok := busy[c.Name]
			if !ok {
				busy[c.Name], last = now, now
			}
			if now.Sub(last) >= time.Duration(mins)*time.Minute {
				log.Printf("host %s: idle for %d minutes, closing its connection", c.Name, mins)
				h.idleClose(c.Name)
				delete(busy, c.Name)
			}
		}
	}
}

func (h *Hub) idleClose(name string) {
	if s, ok := hosts.get(name).(interface{ Suspend() }); ok {
		s.Suspend()
	}
}

func (h *Hub) wakeIdle(name string) error {
	s, ok := hosts.get(name).(interface {
		Suspended() bool
		Resume()
	})
	if !ok || !s.Suspended() {
		return nil
	}
	s.Resume()
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Minute)
	defer cancel()
	return waitConnected(ctx, hosts.get(name))
}

func suspended(name string) bool {
	s, ok := hosts.get(name).(interface{ Suspended() bool })
	return ok && s.Suspended()
}

func presetState(c HostConfig) string {
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	switch c.Preset {
	case "codespaces":
		out, err := exec.CommandContext(ctx, "gh", "codespace", "list", "--json", "name,state").Output()
		if err != nil {
			return ""
		}
		return codespaceState(out, c.Workspace)
	case "coder":
		out, err := exec.CommandContext(ctx, "coder", "list", "-o", "json").Output()
		if err != nil {
			return ""
		}
		return coderState(out, c.Workspace)
	}
	return ""
}

func codespaceState(out []byte, name string) string {
	var list []struct{ Name, State string }
	if json.Unmarshal(out, &list) != nil {
		return ""
	}
	for _, cs := range list {
		if cs.Name == name {
			if cs.State != "" && cs.State != "Available" {
				return "the Codespace is " + strings.ToLower(cs.State)
			}
			return ""
		}
	}
	return "there is no Codespace named " + name
}

func coderState(out []byte, name string) string {
	var list []struct {
		Name   string `json:"name"`
		Latest struct {
			Status string `json:"status"`
		} `json:"latest_build"`
	}
	if json.Unmarshal(out, &list) != nil {
		return ""
	}
	for _, w := range list {
		if w.Name == name {
			if st := w.Latest.Status; st != "" && st != "running" {
				return "the Coder workspace is " + st
			}
			return ""
		}
	}
	return "there is no Coder workspace named " + name
}

func presetConfigText(userConfig string, blocks map[string]string) string {
	var b strings.Builder
	b.WriteString("# Written by Switchboard for its hosted workspace hosts.\n")
	for _, name := range slices.Sorted(maps.Keys(blocks)) {
		fmt.Fprintf(&b, "\n# switchboard host %s\n%s\n# end %s\n", name, strings.TrimSpace(blocks[name]), name)
	}
	fmt.Fprintf(&b, "\nMatch all\nInclude %s\n", userConfig)
	return b.String()
}
