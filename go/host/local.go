package host

import (
	"bufio"
	"bytes"
	"context"
	"errors"
	"io"
	"io/fs"
	"math"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"time"

	"switchboard/sys"
)

type Local struct {
	Starter func(cmd *exec.Cmd, low bool) error
	Reaped  func(p *os.Process)
}

func (*Local) Name() string  { return "" }
func (*Local) IsLocal() bool { return true }
func (*Local) State() State  { return Connected }

func (*Local) Info(context.Context) (Info, error) {
	home, _ := os.UserHomeDir()
	data, _ := os.UserConfigDir()
	if runtime.GOOS == "linux" {
		data = filepath.Join(home, ".local", "share")
		if d := os.Getenv("XDG_DATA_HOME"); filepath.IsAbs(d) {
			data = d
		}
	}
	return Info{OS: runtime.GOOS, Arch: runtime.GOARCH, Home: home, Temp: os.TempDir(), Data: data,
		Cores: runtime.NumCPU(), Shell: os.Getenv("SHELL"), Path: os.Getenv("PATH")}, nil
}

const defaultMax = 64 << 20

type capped struct {
	buf bytes.Buffer
	max int
	cut bool
}

func newCapped(max int) *capped {
	switch {
	case max == 0:
		max = defaultMax
	case max < 0:
		max = math.MaxInt
	}
	return &capped{max: max}
}

func (c *capped) Write(b []byte) (int, error) {
	room := c.max - c.buf.Len()
	if room < len(b) {
		c.cut = true
	}
	if room > 0 {
		c.buf.Write(b[:min(room, len(b))])
	}
	return len(b), nil
}

func (*Local) Run(ctx context.Context, c Cmd) (Result, error) {
	if len(c.Argv) == 0 {
		return Result{}, errors.New("empty command")
	}
	if c.Timeout > 0 {
		var cancel context.CancelFunc
		ctx, cancel = context.WithTimeout(ctx, c.Timeout)
		defer cancel()
	}
	cmd := sys.CommandContext(ctx, resolve(c.Argv[0], c.Env), c.Argv[1:]...)
	cmd.Dir = c.Dir
	if len(c.Env) > 0 {
		cmd.Env = append(os.Environ(), c.Env...)
	}
	if c.Stdin != nil {
		cmd.Stdin = bytes.NewReader(c.Stdin)
	}
	out, errb := newCapped(c.Max), &capped{max: 64 << 10}
	cmd.Stdout, cmd.Stderr = out, errb
	cmd.Cancel = func() error {
		sys.KillTree(cmd.Process)
		return nil
	}
	cmd.WaitDelay = 2 * time.Second
	err := cmd.Run()
	var exit *exec.ExitError
	switch {
	case err == nil:
		return Result{Out: out.buf.Bytes(), Err: errb.buf.Bytes(), Cut: out.cut}, nil
	case errors.As(err, &exit) && ctx.Err() == nil:
		return Result{Out: out.buf.Bytes(), Err: errb.buf.Bytes(), Code: exit.ExitCode(), Cut: out.cut}, nil
	case ctx.Err() != nil:
		return Result{}, ctx.Err()
	}
	return Result{}, err
}

type localProc struct {
	cmd    *exec.Cmd
	stdin  io.WriteCloser
	wmu    sync.Mutex
	stderr *Tail
	done   chan struct{}
	err    error
}

func (l *Local) Start(s Spec, onLine func([]byte)) (Proc, error) {
	if len(s.Argv) == 0 {
		return nil, errors.New("empty command")
	}
	cmd := sys.Command(resolve(s.Argv[0], s.Env), s.Argv[1:]...)
	cmd.Dir = s.Dir
	if len(s.Env) > 0 {
		cmd.Env = append(os.Environ(), s.Env...)
	}
	stdin, err := cmd.StdinPipe()
	if err != nil {
		return nil, err
	}
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		return nil, err
	}
	p := &localProc{cmd: cmd, stdin: stdin, stderr: &Tail{Max: 4096}, done: make(chan struct{})}
	cmd.Stderr = p.stderr
	start := l.Starter
	if start == nil {
		start = sys.StartProcess
	}
	if err := start(cmd, s.Low); err != nil {
		return nil, err
	}
	go func() {
		ReadLines(stdout, onLine)
		p.err = cmd.Wait()
		if l.Reaped != nil {
			l.Reaped(cmd.Process)
		}
		close(p.done)
	}()
	return p, nil
}

const maxLine = 64 << 20

func ReadLines(r io.Reader, fn func([]byte)) {
	br := bufio.NewReaderSize(r, 1<<20)
	var line []byte
	long := false
	for {
		chunk, err := br.ReadSlice('\n')
		if !long && len(line)+len(chunk) > maxLine {
			long, line = true, line[:0]
		}
		if !long {
			line = append(line, chunk...)
		}
		if err == bufio.ErrBufferFull {
			continue
		}
		if !long && (err == nil || len(line) > 0) {
			line = bytes.TrimSuffix(line, []byte("\n"))
			fn(bytes.TrimSuffix(line, []byte("\r")))
		}
		line, long = line[:0], false
		if err != nil {
			return
		}
	}
}

func (p *localProc) Write(line []byte) error {
	p.wmu.Lock()
	defer p.wmu.Unlock()
	_, err := p.stdin.Write(line)
	return err
}

func (p *localProc) CloseInput() error     { return p.stdin.Close() }
func (p *localProc) Done() <-chan struct{} { return p.done }
func (p *localProc) Err() error            { <-p.done; return p.err }
func (p *localProc) Stderr() string        { return p.stderr.String() }
func (p *localProc) Kill()                 { sys.KillTree(p.cmd.Process) }
func (p *localProc) Pid() int              { return p.cmd.Process.Pid }
func (p *localProc) Lost() bool            { return false }

func (*Local) ReadFile(_ context.Context, path string, max int64) ([]byte, error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	if max <= 0 {
		return io.ReadAll(f)
	}
	return io.ReadAll(io.LimitReader(f, max))
}

func (*Local) WriteFile(_ context.Context, path string, data []byte, mode fs.FileMode) error {
	return os.WriteFile(path, data, mode)
}

func (*Local) Stat(_ context.Context, path string) (FileInfo, error) {
	st, err := os.Stat(path)
	if err != nil {
		return FileInfo{}, err
	}
	return FileInfo{Dir: st.IsDir(), Size: st.Size(), Mod: st.ModTime()}, nil
}

func (*Local) Remove(_ context.Context, path string) error    { return os.Remove(path) }
func (*Local) RemoveAll(_ context.Context, path string) error { return os.RemoveAll(path) }
func (*Local) MkdirAll(_ context.Context, path string, mode fs.FileMode) error {
	return os.MkdirAll(path, mode)
}
func (*Local) RealPath(_ context.Context, path string) (string, error) {
	return filepath.EvalSymlinks(path)
}

func (*Local) CopyFile(_ context.Context, src, dst string) error {
	in, err := os.Open(src)
	if err != nil {
		return err
	}
	defer in.Close()
	st, err := in.Stat()
	if err != nil {
		return err
	}
	out, err := os.OpenFile(dst, os.O_WRONLY|os.O_CREATE|os.O_TRUNC, 0o600)
	if err != nil {
		return err
	}
	if _, err := io.Copy(out, in); err != nil {
		out.Close()
		return err
	}
	if err := out.Close(); err != nil {
		return err
	}
	return os.Chtimes(dst, st.ModTime(), st.ModTime())
}

func (*Local) TempFile(_ context.Context, prefix string) (string, error) {
	f, err := os.CreateTemp("", prefix+"*")
	if err != nil {
		return "", err
	}
	f.Close()
	return f.Name(), nil
}

func (*Local) Load(context.Context) (sys.Load, error) { return sys.ReadLoad(), nil }

func (*Local) Usage(_ context.Context, pids []int) (map[int]sys.Usage, error) {
	procs := sys.ReadProcs()
	out := map[int]sys.Usage{}
	for _, pid := range pids {
		out[pid] = sys.TreeUsage(procs, pid)
	}
	return out, nil
}

func (*Local) Relay(_ context.Context, port int) (int, error) { return port, nil }

type Tail struct {
	mu  sync.Mutex
	b   []byte
	Max int
}

func (t *Tail) Write(b []byte) (int, error) {
	t.mu.Lock()
	defer t.mu.Unlock()
	t.b = append(t.b, b...)
	if len(t.b) > t.Max {
		t.b = t.b[len(t.b)-t.Max:]
	}
	return len(b), nil
}

func (t *Tail) String() string {
	t.mu.Lock()
	defer t.mu.Unlock()
	return string(t.b)
}

func resolve(name string, env []string) string {
	if strings.ContainsRune(name, filepath.Separator) {
		return name
	}
	path := ""
	for _, kv := range env {
		if v, ok := strings.CutPrefix(kv, "PATH="); ok {
			path = v
		}
	}
	if path == "" {
		return name
	}
	for _, dir := range filepath.SplitList(path) {
		if dir == "" {
			continue
		}
		p := filepath.Join(dir, name)
		if st, err := os.Stat(p); err == nil && !st.IsDir() && st.Mode()&0o111 != 0 {
			return p
		}
	}
	return name
}

func (*Local) ReadAt(_ context.Context, path string, off int64, n int) ([]byte, error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	b := make([]byte, n)
	k, err := f.ReadAt(b, off)
	if err != nil && !errors.Is(err, io.EOF) {
		return nil, err
	}
	return b[:k], nil
}

func (*Local) Append(_ context.Context, path string, data []byte) error {
	f, err := os.OpenFile(path, os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o600)
	if err != nil {
		return err
	}
	_, err = f.Write(data)
	if cerr := f.Close(); err == nil {
		err = cerr
	}
	return err
}
