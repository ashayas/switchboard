package host

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os/exec"
	"strings"
	"sync"
	"time"
)

type Docker struct {
	Offline
	name      string
	Context   string
	Container string
	User      string
	Folder    string

	mu        sync.Mutex
	state     State
	lastErr   string
	info      *Info
	workspace string
	watchers  []func(State)
	stop      chan struct{}
	started   bool
	bringUp   bool
	retry     chan struct{}
	every     time.Duration
}

var DockerCheckEvery = 15 * time.Second

func NewDocker(name, context, container, user, folder string) *Docker {
	return &Docker{name: name, Context: context, Container: container, User: user, Folder: folder, state: Unreachable, stop: make(chan struct{}), bringUp: true, retry: make(chan struct{}, 1), every: DockerCheckEvery}
}

func (d *Docker) Name() string  { return d.name }
func (d *Docker) IsLocal() bool { return false }

func (d *Docker) State() State {
	d.mu.Lock()
	defer d.mu.Unlock()
	return d.state
}

func (d *Docker) LastError() string {
	d.mu.Lock()
	defer d.mu.Unlock()
	return d.lastErr
}

func (d *Docker) Workspace() string {
	d.mu.Lock()
	defer d.mu.Unlock()
	return d.workspace
}

func (d *Docker) OnState(fn func(State)) {
	d.mu.Lock()
	d.watchers = append(d.watchers, fn)
	d.mu.Unlock()
}

func (d *Docker) setState(st State, why string) {
	d.mu.Lock()
	changed := d.state != st
	d.state = st
	if why != "" || st == Connected {
		d.lastErr = why
	}
	if st != Connected {
		d.info = nil
	}
	ws := append([]func(State){}, d.watchers...)
	d.mu.Unlock()
	if changed {
		for _, fn := range ws {
			fn(st)
		}
	}
}

func (d *Docker) docker(args ...string) []string {
	out := []string{"docker"}
	if d.Context != "" {
		out = append(out, "--context", d.Context)
	}
	return append(out, args...)
}

func (d *Docker) target(args ...string) (string, []string) {
	d.mu.Lock()
	defer d.mu.Unlock()
	if d.User != "" {
		args = append(args, "-u", d.User)
	}
	return d.Container, args
}

func (d *Docker) Command(script string) []string {
	c, args := d.target("exec", "-i")
	return d.docker(append(args, c, "sh", "-c", script)...)
}

func (d *Docker) Terminal(script string) string {
	c, args := d.target("exec", "-it")
	if c == "" {
		c = "<container>"
	}
	args = append(args, c, "sh", "-l")
	if script != "" {
		args = append(args, "-c", script)
	}
	return Line(d.docker(args...))
}

func (d *Docker) Detached(ctx context.Context, argv []string) error {
	c, args := d.target("exec", "-d")
	full := d.docker(append(append(args, c), argv...)...)
	out, err := exec.CommandContext(ctx, full[0], full[1:]...).CombinedOutput()
	if err != nil {
		return fmt.Errorf("docker exec: %s", firstLine(string(out), err))
	}
	return nil
}

func (d *Docker) Begin() {
	d.mu.Lock()
	if d.started {
		d.mu.Unlock()
		return
	}
	d.started = true
	d.mu.Unlock()
	go func() {
		for {
			ctx, cancel := context.WithTimeout(context.Background(), 5*time.Minute)
			err := d.Up(ctx)
			cancel()
			if err != nil {
				d.setState(Unreachable, err.Error())
			} else {
				d.setState(Connected, "")
			}
			select {
			case <-d.stop:
				d.setState(Unreachable, "disconnected")
				return
			case <-time.After(d.every):
			case <-d.retry:
			}
		}
	}()
}

func (d *Docker) BringUp() {
	d.mu.Lock()
	d.bringUp = true
	d.mu.Unlock()
	d.Reconnect()
}

func (d *Docker) Reconnect() {
	select {
	case d.retry <- struct{}{}:
	default:
	}
}

func (d *Docker) Close() {
	d.mu.Lock()
	defer d.mu.Unlock()
	select {
	case <-d.stop:
	default:
		close(d.stop)
	}
}

type devcontainerUp struct {
	Outcome   string `json:"outcome"`
	Container string `json:"containerId"`
	User      string `json:"remoteUser"`
	Workspace string `json:"remoteWorkspaceFolder"`
	Message   string `json:"message"`
}

func (d *Docker) Up(ctx context.Context) error {
	d.mu.Lock()
	up := d.bringUp && d.Folder != ""
	d.bringUp = false
	known := d.Container != ""
	d.mu.Unlock()
	if d.Folder != "" && !up && !known {
		return errors.New("the dev container is not up; Reconnect brings it up")
	}
	if up {
		out, err := exec.CommandContext(ctx, "devcontainer", "up", "--workspace-folder", d.Folder).Output()
		var up devcontainerUp
		for _, line := range bytes.Split(out, []byte("\n")) {
			_ = json.Unmarshal(line, &up)
		}
		if up.Outcome != "success" {
			if up.Message != "" {
				return errors.New("devcontainer up: " + up.Message)
			}
			if err != nil {
				return fmt.Errorf("devcontainer up: %w", err)
			}
			return errors.New("devcontainer up did not report a container")
		}
		d.mu.Lock()
		d.Container, d.workspace = up.Container, up.Workspace
		if d.User == "" {
			d.User = up.User
		}
		d.mu.Unlock()
	}
	d.mu.Lock()
	c := d.Container
	d.mu.Unlock()
	argv := d.docker("inspect", "-f", "{{.State.Running}}", c)
	out, err := exec.CommandContext(ctx, argv[0], argv[1:]...).CombinedOutput()
	if err != nil {
		return fmt.Errorf("docker inspect: %s", firstLine(string(out), err))
	}
	if strings.TrimSpace(string(out)) != "true" {
		if d.Folder != "" {
			return errors.New("the dev container is not running; Reconnect brings it up")
		}
		return fmt.Errorf("the container %s is not running", c)
	}
	return nil
}

func (d *Docker) rawRun(ctx context.Context, c Cmd, script string) (Result, error) {
	if c.Timeout == 0 {
		c.Timeout = 2 * time.Minute
	}
	ctx, cancel := context.WithTimeout(ctx, c.Timeout)
	defer cancel()
	argv := d.Command(script)
	cmd := exec.CommandContext(ctx, argv[0], argv[1:]...)
	if c.Stdin != nil {
		cmd.Stdin = bytes.NewReader(c.Stdin)
	}
	out, errb := newCapped(c.Max), &capped{max: 64 << 10}
	cmd.Stdout, cmd.Stderr = out, errb
	err := cmd.Run()
	var exit *exec.ExitError
	switch {
	case err == nil:
		return Result{Out: out.buf.Bytes(), Err: errb.buf.Bytes(), Cut: out.cut}, nil
	case ctx.Err() != nil:
		return Result{}, fmt.Errorf("the container did not answer in %s", c.Timeout)
	case errors.As(err, &exit):
		return Result{Out: out.buf.Bytes(), Err: errb.buf.Bytes(), Code: exit.ExitCode(), Cut: out.cut}, nil
	}
	return Result{}, err
}

func (d *Docker) Info(ctx context.Context) (Info, error) {
	d.mu.Lock()
	info := d.info
	d.mu.Unlock()
	if info != nil {
		return *info, nil
	}
	r, err := d.rawRun(ctx, Cmd{Timeout: 30 * time.Second}, probeScript)
	if err != nil {
		return Info{}, err
	}
	if r.Code != 0 {
		return Info{}, fmt.Errorf("could not read the container's details: %s", firstLine(string(r.Err), nil))
	}
	got, err := parseProbe(string(r.Out))
	if err != nil {
		return Info{}, err
	}
	d.mu.Lock()
	d.info = &got
	d.mu.Unlock()
	return got, nil
}

func (d *Docker) Run(ctx context.Context, c Cmd) (Result, error) {
	path := ""
	if info, err := d.Info(ctx); err == nil {
		path = info.Path
	}
	return d.rawRun(ctx, c, execLine(c.Dir, c.Env, path, false, c.Argv, ""))
}

func (d *Docker) MkdirAll(ctx context.Context, path string, mode fs.FileMode) error {
	r, err := d.rawRun(ctx, Cmd{}, `mkdir -p -m `+octal(mode)+` -- `+Quote(path))
	if err == nil && r.Code != 0 {
		err = errors.New(strings.TrimSpace(string(r.Err)))
	}
	return err
}

func (d *Docker) WriteFile(ctx context.Context, path string, data []byte, mode fs.FileMode) error {
	r, err := d.rawRun(ctx, Cmd{Stdin: data}, `umask 077
t=$(mktemp `+Quote(path+".XXXXXXXX")+`) || exit 1
cat > "$t" && chmod `+octal(mode)+` "$t" && mv -f "$t" `+Quote(path)+` || { rm -f "$t"; exit 1; }`)
	if err == nil && r.Code != 0 {
		err = errors.New(strings.TrimSpace(string(r.Err)))
	}
	return err
}

func octal(mode fs.FileMode) string { return fmt.Sprintf("%o", mode.Perm()) }

func (d *Docker) Stat(ctx context.Context, path string) (FileInfo, error) {
	q := Quote(path)
	r, err := d.rawRun(ctx, Cmd{}, `[ -e `+q+` ] || exit 44
stat -L -c '%F|%s|%Y' -- `+q+` 2>/dev/null || stat -L -f '%HT|%z|%m' -- `+q)
	if err != nil {
		return FileInfo{}, err
	}
	if r.Code == 44 {
		return FileInfo{}, &fs.PathError{Op: "stat", Path: path, Err: fs.ErrNotExist}
	}
	if r.Code != 0 {
		return FileInfo{}, fmt.Errorf("stat %s: %s", path, strings.TrimSpace(string(r.Err)))
	}
	return parseStat(string(r.Out))
}
