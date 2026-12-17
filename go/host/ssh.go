package host

import (
	"bytes"
	"context"
	"crypto/rand"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"log"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"

	"switchboard/sys"
)

type SSH struct {
	name, target string
	opts         []string
	ctlDir       string
	ctlTag       string
	Wake         string
	Direct       bool
	Explain      func() string

	mu         sync.Mutex
	state      State
	info       *Info
	master     *os.Process
	masterDone chan struct{}
	relays     map[int]int
	watchers   []func(State)
	closed     bool
	suspended  bool
	lastErr    string
	envFile    string
	retry      chan struct{}
	started    bool
}

var DirectDefault = runtime.GOOS == "windows"

func NewSSH(name, target string, opts []string) *SSH {
	return &SSH{name: name, target: target, opts: opts, state: Unreachable, relays: map[int]int{}, retry: make(chan struct{}, 1), Direct: DirectDefault}
}

func (s *SSH) Name() string   { return s.name }
func (s *SSH) IsLocal() bool  { return false }
func (s *SSH) Target() string { return s.target }

func (s *SSH) Terminal(script string) string {
	argv := append(append([]string{"ssh"}, s.opts...), "-t", s.target)
	if script != "" {
		argv = append(argv, RemoteCommand(script))
	}
	return Line(argv)
}

func RemoteCommand(script string) string {
	plain := true
	for _, r := range script {
		if !(r >= 'a' && r <= 'z' || r >= 'A' && r <= 'Z' || r >= '0' && r <= '9' || strings.ContainsRune(" -_./:@%+,", r)) {
			plain = false
			break
		}
	}
	if plain {
		return script
	}
	return "sh -c " + Quote(script)
}

func (s *SSH) State() State {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.state
}

func (s *SSH) LastError() string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.lastErr
}

func (s *SSH) OnState(fn func(State)) {
	s.mu.Lock()
	s.watchers = append(s.watchers, fn)
	s.mu.Unlock()
}

func (s *SSH) setState(st State, why string) {
	s.mu.Lock()
	changed := s.state != st
	s.state = st
	if why != "" || st == Connected {
		s.lastErr = why
	}
	ws := append([]func(State){}, s.watchers...)
	s.mu.Unlock()
	if changed {
		for _, fn := range ws {
			fn(st)
		}
	}
}

func ControlDir() (string, error) {
	dir := filepath.Join("/tmp", "switchboard-"+strconv.Itoa(os.Getuid()))
	if err := os.Mkdir(dir, 0o700); err != nil && !errors.Is(err, fs.ErrExist) {
		return "", err
	}
	st, err := os.Lstat(dir)
	if err != nil {
		return "", err
	}
	if !st.IsDir() || st.Mode().Perm() != 0o700 {
		return "", fmt.Errorf("%s is not a private folder", dir)
	}
	if !ownedByMe(st) {
		return "", fmt.Errorf("%s belongs to another user", dir)
	}
	return dir, nil
}

func (s *SSH) ctlPath() string {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.ctlDir == "" {
		d, err := ControlDir()
		if err != nil {
			log.Printf("ssh control folder: %v", err)
			d = os.TempDir()
		}
		s.ctlDir = d
	}
	if s.ctlTag == "" {
		var b [4]byte
		_, _ = rand.Read(b[:])
		s.ctlTag = strconv.Itoa(os.Getpid()) + "-" + hex.EncodeToString(b[:])
	}
	return filepath.Join(s.ctlDir, s.ctlTag)
}

func (s *SSH) baseArgs() []string {
	return append(s.muxArgs(), "-o", "ClearAllForwardings=yes")
}

func (s *SSH) muxArgs() []string {
	args := append([]string{}, s.opts...)
	if !s.Direct {
		args = append(args, "-o", "ControlPath="+s.ctlPath())
	}
	return append(args, "-T",
		"-o", "BatchMode=yes",
		"-o", "ServerAliveInterval=15",
		"-o", "ServerAliveCountMax=3",
		"-o", "ForwardAgent=no",
		"-o", "ForwardX11=no",
		"-o", "ConnectTimeout=10")
}

func (s *SSH) Command(script string) []string {
	args := s.baseArgs()
	if !s.Direct {
		args = append(args, "-o", "ControlMaster=no")
	}
	return append([]string{"ssh"}, append(args, s.target, "--", Wrap(script))...)
}

func (s *SSH) Begin() {
	s.mu.Lock()
	if s.started {
		s.mu.Unlock()
		return
	}
	s.started = true
	s.mu.Unlock()
	go s.keep()
}

func (s *SSH) Reconnect() {
	select {
	case s.retry <- struct{}{}:
	default:
	}
}

func (s *SSH) Close() {
	s.mu.Lock()
	s.closed = true
	m := s.master
	s.mu.Unlock()
	if m != nil {
		endProcess(m)
	}
	s.Reconnect()
}

func endProcess(p *os.Process) {
	if runtime.GOOS == "windows" || p.Signal(syscall.SIGTERM) != nil {
		_ = p.Kill()
	}
}

func (s *SSH) keep() {
	wait := time.Second
	for {
		s.mu.Lock()
		closed, suspended := s.closed, s.suspended
		s.mu.Unlock()
		if closed {
			s.setState(Unreachable, "disconnected")
			return
		}
		if suspended {
			s.setState(Unreachable, IdleReason)
			<-s.retry
			continue
		}
		ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
		err := s.Connect(ctx)
		cancel()
		if err == nil {
			wait = time.Second
			s.mu.Lock()
			done := s.masterDone
			s.mu.Unlock()
			<-done
			s.mu.Lock()
			s.master, s.masterDone, s.relays = nil, nil, map[int]int{}
			s.mu.Unlock()
			s.setState(Unreachable, "the connection dropped")
			continue
		}
		why := err.Error()
		if s.Explain != nil {
			if e := s.Explain(); e != "" {
				why = e + "; " + why
			}
		}
		s.setState(Unreachable, why)
		select {
		case <-time.After(wait):
		case <-s.retry:
		}
		wait = min(wait*2, time.Minute)
	}
}

func (s *SSH) Connect(ctx context.Context) error {
	s.mu.Lock()
	if s.master != nil {
		s.mu.Unlock()
		return nil
	}
	s.mu.Unlock()
	s.setState(Connecting, "")
	s.mu.Lock()
	wakeCmd := s.Wake
	s.mu.Unlock()
	if wakeCmd != "" {
		wake := shellCmd(ctx, wakeCmd)
		if out, err := wake.CombinedOutput(); err != nil {
			return fmt.Errorf("the wake command failed: %s", firstLine(string(out), err))
		}
	}
	if !s.Direct {
		_ = os.Remove(s.ctlPath())
	}
	args := append(s.baseArgs(), "-N", "-o", "ControlMaster=yes", "-o", "ControlPersist=no", s.target)
	if s.Direct {
		args = append(s.baseArgs(), "-N", s.target)
	}
	m := exec.Command("ssh", args...)
	ownGroup(m)
	errb := &Tail{Max: 4096}
	m.Stderr = errb
	if err := m.Start(); err != nil {
		return err
	}
	done := make(chan struct{})
	go func() { _ = m.Wait(); close(done) }()
	for !s.Direct {
		check := exec.CommandContext(ctx, "ssh", append(s.baseArgs(), "-O", "check", s.target)...)
		if check.Run() == nil {
			break
		}
		select {
		case <-done:
			return errors.New(SSHFailure(errb.String()))
		case <-ctx.Done():
			endProcess(m.Process)
			return errors.New("ssh did not connect in time")
		case <-time.After(150 * time.Millisecond):
		}
	}
	s.mu.Lock()
	closed := s.closed
	if !closed {
		s.master, s.masterDone, s.info = m.Process, done, nil
	}
	s.mu.Unlock()
	if closed {
		endProcess(m.Process)
		<-done
		return errors.New("the host was closed")
	}
	info, err := s.probe(ctx)
	if err == nil {
		s.writeLoginEnv(ctx, info)
	}
	if err != nil {
		endProcess(m.Process)
		<-done
		s.mu.Lock()
		s.master, s.masterDone = nil, nil
		s.mu.Unlock()
		if s.Direct && errb.String() != "" {
			return errors.New(SSHFailure(errb.String()))
		}
		return err
	}
	s.setState(Connected, "")
	return nil
}

func SSHFailure(stderr string) string {
	stderr = Redact(stderr)
	low := strings.ToLower(stderr)
	switch {
	case strings.Contains(low, "host key verification failed"), strings.Contains(low, "no matching host key"):
		return "the host key is not known. Connect once in a terminal with ssh to accept it"
	case strings.Contains(low, "permission denied"):
		return "ssh could not sign in without asking. Connect once in a terminal, or load the key into ssh-agent"
	case strings.Contains(low, "tailscale") || strings.Contains(low, "check mode"):
		return "Tailscale wants a fresh check. Connect once in a terminal"
	case strings.Contains(low, "could not resolve"):
		return "the host name does not resolve"
	case strings.Contains(low, "connection refused"):
		return "the host refused the connection"
	case strings.Contains(low, "timed out"):
		return "the connection timed out"
	}
	if line := strings.TrimSpace(lastLine(stderr)); line != "" {
		return line
	}
	return "ssh could not connect"
}

func lastLine(s string) string {
	s = strings.TrimSpace(s)
	if i := strings.LastIndexByte(s, '\n'); i >= 0 {
		return s[i+1:]
	}
	return s
}

func firstLine(s string, err error) string {
	s = strings.TrimSpace(s)
	if i := strings.IndexByte(s, '\n'); i >= 0 {
		s = s[:i]
	}
	if s == "" && err != nil {
		return err.Error()
	}
	return s
}

func (s *SSH) ready() error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.master == nil {
		return ErrOffline
	}
	return nil
}

const (
	infoMark = "__switchboard_info__"
	pathMark = "__switchboard_path__"
	envMark  = "__switchboard_env__"
)

const probeScript = `printf '%s\n' ` + infoMark + `
uname -s; uname -m
printf '%s\n' "$HOME"
printf '%s\n' "${TMPDIR:-/tmp}"
getconf _NPROCESSORS_ONLN 2>/dev/null || nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 1
printf '%s\n' "${SHELL:-/bin/sh}"
printf '%s\n' "${XDG_DATA_HOME:-}"
e=$("${SHELL:-/bin/sh}" -ilc 'printf "` + envMark + `"; env | base64 | tr -d "\n"; printf "` + envMark + `"' </dev/null 2>/dev/null)
case "$e" in
*` + envMark + `*` + envMark + `*) printf '%s\n' "$e" ;;
*)
	p=$("${SHELL:-/bin/sh}" -ilc 'printf "` + pathMark + `%s` + pathMark + `" "$PATH"' </dev/null 2>/dev/null)
	case "$p" in *` + pathMark + `*) ;; *) p=$("${SHELL:-/bin/sh}" -lc 'env' </dev/null 2>/dev/null | sed -n 's/^PATH=\(.*\)$/` + pathMark + `\1` + pathMark + `/p') ;; esac
	printf '%s\n' "$p" ;;
esac
`

func (s *SSH) probe(ctx context.Context) (Info, error) {
	out, err := s.rawRun(ctx, Cmd{Timeout: 20 * time.Second}, probeScript)
	if err != nil {
		return Info{}, err
	}
	if out.Code != 0 {
		return Info{}, fmt.Errorf("could not read the host's details: %s", firstLine(string(out.Err), nil))
	}
	info, err := parseProbe(string(out.Out))
	if err != nil {
		return Info{}, err
	}
	s.mu.Lock()
	s.info = &info
	s.mu.Unlock()
	return info, nil
}

func parseProbe(out string) (Info, error) {
	_, rest, ok := strings.Cut(out, infoMark+"\n")
	if !ok {
		return Info{}, errors.New("the host did not answer the probe")
	}
	lines := strings.Split(rest, "\n")
	if len(lines) < 8 {
		return Info{}, errors.New("the host's probe answer was short")
	}
	info := Info{OS: strings.ToLower(strings.TrimSpace(lines[0])), Arch: strings.TrimSpace(lines[1]),
		Home: lines[2], Temp: strings.TrimRight(lines[3], "/"), Shell: lines[5]}
	info.Cores, _ = strconv.Atoi(strings.TrimSpace(lines[4]))
	if info.Cores < 1 {
		info.Cores = 1
	}
	switch info.Arch {
	case "x86_64":
		info.Arch = "amd64"
	case "aarch64":
		info.Arch = "arm64"
	}
	switch {
	case info.OS == "darwin":
		info.Data = info.Home + "/Library/Application Support"
	case strings.HasPrefix(lines[6], "/"):
		info.Data = lines[6]
	default:
		info.Data = info.Home + "/.local/share"
	}
	if parts := strings.Split(strings.Join(lines[7:], "\n"), pathMark); len(parts) >= 3 {
		info.Path = parts[len(parts)-2]
	}
	if parts := strings.Split(rest, envMark); len(parts) >= 3 {
		if raw, err := base64.StdEncoding.DecodeString(strings.TrimSpace(parts[len(parts)-2])); err == nil {
			info.Env = LoginEnv(string(raw))
		}
	}
	for _, kv := range info.Env {
		if v, ok := strings.CutPrefix(kv, "PATH="); ok && info.Path == "" {
			info.Path = v
		}
	}
	return info, nil
}

func (s *SSH) Info(ctx context.Context) (Info, error) {
	s.mu.Lock()
	info := s.info
	s.mu.Unlock()
	if info != nil {
		return *info, nil
	}
	if err := s.ready(); err != nil {
		return Info{}, err
	}
	return s.probe(ctx)
}

func (s *SSH) rawRun(ctx context.Context, c Cmd, script string) (Result, error) {
	if err := s.ready(); err != nil {
		return Result{}, err
	}
	if c.Timeout == 0 {
		c.Timeout = 2 * time.Minute
	}
	ctx, cancel := context.WithTimeout(ctx, c.Timeout)
	defer cancel()
	argv := s.Command(script)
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
		return Result{}, fmt.Errorf("the host did not answer in %s", c.Timeout)
	case errors.As(err, &exit) && exit.ExitCode() == 255:
		if s.ready() != nil {
			return Result{}, ErrOffline
		}
		return Result{}, errors.New(SSHFailure(errb.buf.String()))
	case errors.As(err, &exit):
		return Result{Out: out.buf.Bytes(), Err: errb.buf.Bytes(), Code: exit.ExitCode(), Cut: out.cut}, nil
	}
	return Result{}, err
}

func (s *SSH) path() string {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.info != nil {
		return s.info.Path
	}
	return ""
}

func (s *SSH) Run(ctx context.Context, c Cmd) (Result, error) {
	if len(c.Argv) == 0 {
		return Result{}, errors.New("empty command")
	}
	line := execLine(c.Dir, c.Env, s.path(), false, c.Argv, s.loginEnvFile())
	return s.rawRun(ctx, c, line)
}

func (s *SSH) Script(ctx context.Context, script string, stdin []byte) (Result, error) {
	pre := ""
	if p := s.path(); p != "" {
		pre = "PATH=" + Quote(p) + "; export PATH\n"
	}
	return s.rawRun(ctx, Cmd{Stdin: stdin}, pre+script)
}

const pidMark = "__switchboard_pid__ "

type sshProc struct {
	cmd    *exec.Cmd
	stdin  io.WriteCloser
	wmu    sync.Mutex
	stderr *Tail
	done   chan struct{}
	err    error
	pid    int
	pidSet chan struct{}
	lost   bool
	host   *SSH
}

func (s *SSH) Start(sp Spec, onLine func([]byte)) (Proc, error) {
	if err := s.ready(); err != nil {
		return nil, err
	}
	if len(sp.Argv) == 0 {
		return nil, errors.New("empty command")
	}
	script := `printf '` + pidMark + `%s\n' "$$" >&2` + "\n" + execLine(sp.Dir, sp.Env, s.path(), sp.Low, sp.Argv, s.loginEnvFile())
	argv := s.Command(script)
	cmd := exec.Command(argv[0], argv[1:]...)
	ownGroup(cmd)
	stdin, err := cmd.StdinPipe()
	if err != nil {
		return nil, err
	}
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		return nil, err
	}
	stderr, err := cmd.StderrPipe()
	if err != nil {
		return nil, err
	}
	p := &sshProc{cmd: cmd, stdin: stdin, stderr: &Tail{Max: 4096}, done: make(chan struct{}), pidSet: make(chan struct{}), host: s}
	if err := cmd.Start(); err != nil {
		return nil, err
	}
	errDone := make(chan struct{})
	go func() {
		defer close(errDone)
		p.readStderr(stderr)
	}()
	go func() {
		ReadLines(stdout, onLine)
		<-errDone
		p.err = cmd.Wait()
		var exit *exec.ExitError
		if errors.As(p.err, &exit) && exit.ExitCode() == 255 || p.err != nil && p.host != nil && p.host.Suspended() {
			p.lost = true
		}
		close(p.done)
	}()
	return p, nil
}

func (p *sshProc) readStderr(r io.Reader) {
	found := false
	ReadLines(r, func(line []byte) {
		if !found {
			if rest, ok := bytes.CutPrefix(line, []byte(pidMark)); ok {
				found = true
				p.pid, _ = strconv.Atoi(string(rest))
				close(p.pidSet)
				return
			}
		}
		p.stderr.Write(append(line, '\n'))
	})
	if !found {
		close(p.pidSet)
	}
}

func (p *sshProc) Write(line []byte) error {
	p.wmu.Lock()
	defer p.wmu.Unlock()
	_, err := p.stdin.Write(line)
	return err
}

func (p *sshProc) CloseInput() error     { return p.stdin.Close() }
func (p *sshProc) Done() <-chan struct{} { return p.done }
func (p *sshProc) Err() error            { <-p.done; return p.err }
func (p *sshProc) Stderr() string        { return Redact(p.stderr.String()) }
func (p *sshProc) Lost() bool            { <-p.done; return p.lost }

func (p *sshProc) Pid() int {
	select {
	case <-p.pidSet:
		return p.pid
	case <-time.After(5 * time.Second):
		return 0
	}
}

func (p *sshProc) Kill() {
	if pid := p.Pid(); pid > 0 {
		ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
		_, _ = p.host.rawRun(ctx, Cmd{}, killTreeScript(pid))
		cancel()
	}
	if p.cmd.Process != nil {
		_ = p.cmd.Process.Kill()
	}
}

func killTreeScript(pid int) string {
	return `tree() { echo "$1"; for c in $(ps -A -o pid=,ppid= | awk -v p="$1" '$2==p{print $1}'); do tree "$c"; done; }
ps=$(tree ` + strconv.Itoa(pid) + `)
kill -TERM $ps 2>/dev/null
i=0; while [ $i -lt 20 ]; do alive=; for x in $ps; do kill -0 "$x" 2>/dev/null && alive=1; done; [ -z "$alive" ] && exit 0; sleep 0.1; i=$((i+1)); done
kill -KILL $ps 2>/dev/null
exit 0
`
}

func (s *SSH) fileErr(r Result, path string) error {
	msg := strings.TrimSpace(string(r.Err))
	if strings.Contains(msg, "No such file") || strings.Contains(msg, "not found") || r.Code == 44 {
		return &fs.PathError{Op: "open", Path: path, Err: fs.ErrNotExist}
	}
	if msg == "" {
		msg = "exit status " + strconv.Itoa(r.Code)
	}
	return &fs.PathError{Op: "open", Path: path, Err: errors.New(msg)}
}

func (s *SSH) ReadFile(ctx context.Context, path string, max int64) ([]byte, error) {
	script := `[ -e ` + Quote(path) + ` ] || exit 44
`
	if max > 0 {
		script += `head -c ` + strconv.FormatInt(max, 10) + ` -- ` + Quote(path)
	} else {
		script += `cat -- ` + Quote(path)
	}
	r, err := s.rawRun(ctx, Cmd{Max: -1, Timeout: 30 * time.Minute}, script)
	if err != nil {
		return nil, err
	}
	if r.Code != 0 {
		return nil, s.fileErr(r, path)
	}
	return r.Out, nil
}

func (s *SSH) WriteFile(ctx context.Context, path string, data []byte, mode fs.FileMode) error {
	script := `umask 077
t=$(mktemp ` + Quote(path+".XXXXXXXX") + `) || exit 1
cat > "$t" && chmod ` + strconv.FormatUint(uint64(mode.Perm()), 8) + ` "$t" && mv -f "$t" ` + Quote(path) + ` || { rm -f "$t"; exit 1; }`
	r, err := s.rawRun(ctx, Cmd{Stdin: data}, script)
	if err != nil {
		return err
	}
	if r.Code != 0 {
		return s.fileErr(r, path)
	}
	return nil
}

func (s *SSH) Stat(ctx context.Context, path string) (FileInfo, error) {
	q := Quote(path)
	r, err := s.rawRun(ctx, Cmd{}, `[ -e `+q+` ] || exit 44
stat -L -c '%F|%s|%Y' -- `+q+` 2>/dev/null || stat -L -f '%HT|%z|%m' -- `+q)
	if err != nil {
		return FileInfo{}, err
	}
	if r.Code != 0 {
		return FileInfo{}, s.fileErr(r, path)
	}
	return parseStat(string(r.Out))
}

func parseStat(out string) (FileInfo, error) {
	f := strings.Split(strings.TrimSpace(out), "|")
	if len(f) != 3 {
		return FileInfo{}, fmt.Errorf("unexpected stat output %q", out)
	}
	size, _ := strconv.ParseInt(f[1], 10, 64)
	sec, _ := strconv.ParseInt(f[2], 10, 64)
	return FileInfo{Dir: strings.Contains(strings.ToLower(f[0]), "directory"), Size: size, Mod: time.Unix(sec, 0)}, nil
}

func (s *SSH) simple(ctx context.Context, path, script string) error {
	r, err := s.rawRun(ctx, Cmd{}, script)
	if err != nil {
		return err
	}
	if r.Code != 0 {
		return s.fileErr(r, path)
	}
	return nil
}

func (s *SSH) Remove(ctx context.Context, path string) error {
	return s.simple(ctx, path, `[ -e `+Quote(path)+` ] || [ -L `+Quote(path)+` ] || exit 44
rm -f -- `+Quote(path))
}

func (s *SSH) RemoveAll(ctx context.Context, path string) error {
	return s.simple(ctx, path, `rm -rf -- `+Quote(path))
}

func (s *SSH) MkdirAll(ctx context.Context, path string, mode fs.FileMode) error {
	return s.simple(ctx, path, `mkdir -p -m `+strconv.FormatUint(uint64(mode.Perm()), 8)+` -- `+Quote(path))
}

func (s *SSH) RealPath(ctx context.Context, path string) (string, error) {
	r, err := s.rawRun(ctx, Cmd{}, realPathScript(path))
	if err != nil {
		return "", err
	}
	if r.Code != 0 {
		return "", s.fileErr(r, path)
	}
	return strings.TrimSpace(string(r.Out)), nil
}

func realPathScript(path string) string {
	arg := path
	if !strings.HasPrefix(arg, "/") {
		arg = "./" + arg
	}
	q, a := Quote(path), Quote(arg)
	return `[ -e ` + q + ` ] || exit 44
if [ -d ` + q + ` ]; then cd -P -- ` + q + ` && pwd -P; else realpath ` + a + `; fi`
}

func (s *SSH) CopyFile(ctx context.Context, src, dst string) error {
	return s.simple(ctx, src, `[ -e `+Quote(src)+` ] || exit 44
(umask 077; cp -p -- `+Quote(src)+` `+Quote(dst)+`)`)
}

func (s *SSH) TempFile(ctx context.Context, prefix string) (string, error) {
	r, err := s.rawRun(ctx, Cmd{}, `umask 077; mktemp "${TMPDIR:-/tmp}/`+strings.ReplaceAll(prefix, "'", "")+`XXXXXXXX"`)
	if err != nil {
		return "", err
	}
	if r.Code != 0 {
		return "", errors.New(strings.TrimSpace(string(r.Err)))
	}
	return strings.TrimSpace(string(r.Out)), nil
}

const loadScript = `getconf _NPROCESSORS_ONLN 2>/dev/null || nproc 2>/dev/null || sysctl -n hw.ncpu
if [ -r /proc/loadavg ]; then
echo __proc__; cat /proc/loadavg; echo __mem__; cat /proc/meminfo
else
echo __sysctl__; sysctl -n vm.loadavg; echo __lvl__; sysctl -n kern.memorystatus_level; echo __pr__; sysctl -n kern.memorystatus_vm_pressure_level; echo __sw__; sysctl -n vm.swapusage
fi
`

func (s *SSH) Load(ctx context.Context) (sys.Load, error) {
	r, err := s.rawRun(ctx, Cmd{Timeout: 20 * time.Second}, loadScript)
	if err != nil {
		return sys.Load{}, err
	}
	return ParseLoad(string(r.Out)), nil
}

func ParseLoad(out string) sys.Load {
	first, rest, _ := strings.Cut(out, "\n")
	cores, _ := strconv.Atoi(strings.TrimSpace(first))
	section := func(name, next string) string {
		_, after, ok := strings.Cut(rest, name+"\n")
		if !ok {
			return ""
		}
		if next != "" {
			after, _, _ = strings.Cut(after, next+"\n")
		}
		return after
	}
	if strings.Contains(rest, "__proc__\n") {
		return sys.ParseProcLoad(cores, section("__proc__", "__mem__"), section("__mem__", ""))
	}
	return sys.ParseSysctlLoad(cores, section("__sysctl__", "__lvl__"), section("__lvl__", "__pr__"),
		section("__pr__", "__sw__"), section("__sw__", ""))
}

func (s *SSH) Usage(ctx context.Context, pids []int) (map[int]sys.Usage, error) {
	r, err := s.rawRun(ctx, Cmd{Timeout: 20 * time.Second}, `ps -A -o pid=,ppid=,%cpu=,rss=,comm=`)
	if err != nil {
		return nil, err
	}
	procs := sys.ParseProcs(string(r.Out))
	out := map[int]sys.Usage{}
	for _, pid := range pids {
		out[pid] = sys.TreeUsage(procs, pid)
	}
	return out, nil
}

func (s *SSH) Relay(ctx context.Context, port int) (int, error) {
	if err := s.ready(); err != nil {
		return 0, err
	}
	if s.Direct {
		return 0, errors.New("plain ssh without connection sharing cannot forward the tool server; use the helper")
	}
	s.mu.Lock()
	if p, ok := s.relays[port]; ok {
		s.mu.Unlock()
		return p, nil
	}
	s.mu.Unlock()
	spec := "127.0.0.1:0:127.0.0.1:" + strconv.Itoa(port)
	cmd := exec.CommandContext(ctx, "ssh", append(s.muxArgs(), "-O", "forward", "-R", spec, s.target)...)
	var errb bytes.Buffer
	cmd.Stderr = &errb
	out, err := cmd.Output()
	if err != nil {
		return 0, fmt.Errorf("the host refused a forwarded port: %s", firstLine(errb.String(), err))
	}
	p, err := strconv.Atoi(strings.TrimSpace(string(out)))
	if err != nil || p <= 0 {
		return 0, fmt.Errorf("ssh did not report the forwarded port: %q", strings.TrimSpace(string(out)))
	}
	s.mu.Lock()
	s.relays[port] = p
	s.mu.Unlock()
	return p, nil
}

func (s *SSH) Drop() {
	if s.Direct {
		s.mu.Lock()
		m := s.master
		s.mu.Unlock()
		if m != nil {
			_ = m.Kill()
		}
		return
	}
	_ = exec.Command("ssh", append(s.muxArgs(), "-O", "exit", s.target)...).Run()
}

func (s *SSH) Suspend() {
	s.mu.Lock()
	s.suspended = true
	s.mu.Unlock()
	s.setState(Unreachable, IdleReason)
	s.Drop()
	s.Reconnect()
}

func (s *SSH) Resume() {
	s.mu.Lock()
	s.suspended = false
	s.mu.Unlock()
	s.Reconnect()
}

func (s *SSH) Suspended() bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.suspended
}

func (s *SSH) SetWake(w string) {
	s.mu.Lock()
	s.Wake = w
	s.mu.Unlock()
}

func (s *SSH) ReadAt(ctx context.Context, path string, off int64, n int) ([]byte, error) {
	q := Quote(path)
	r, err := s.rawRun(ctx, Cmd{Max: -1, Timeout: 10 * time.Minute}, `[ -e `+q+` ] || exit 44
tail -c +`+strconv.FormatInt(off+1, 10)+` -- `+q+` | head -c `+strconv.Itoa(n))
	if err != nil {
		return nil, err
	}
	if r.Code != 0 {
		return nil, s.fileErr(r, path)
	}
	return r.Out, nil
}

func (s *SSH) Append(ctx context.Context, path string, data []byte) error {
	r, err := s.rawRun(ctx, Cmd{Stdin: data, Timeout: 10 * time.Minute}, `umask 077
cat >> `+Quote(path))
	if err != nil {
		return err
	}
	if r.Code != 0 {
		return s.fileErr(r, path)
	}
	return nil
}

func (s *SSH) writeLoginEnv(ctx context.Context, info Info) {
	file := ""
	if len(info.Env) > 0 && info.Data != "" {
		dir := info.Data + "/switchboard"
		file = dir + "/login.env"
		if s.MkdirAll(ctx, dir, 0o700) != nil || s.WriteFile(ctx, file, []byte(EnvFile(info.Env)), 0o600) != nil {
			file = ""
		}
	}
	s.mu.Lock()
	s.envFile = file
	s.mu.Unlock()
}

func (s *SSH) loginEnvFile() string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.envFile
}

func EndOrphanMasters() {
	if runtime.GOOS == "windows" {
		return
	}
	dir, err := ControlDir()
	if err != nil {
		return
	}
	entries, err := os.ReadDir(dir)
	if err != nil {
		return
	}
	for _, e := range entries {
		owner, _, ok := strings.Cut(e.Name(), "-")
		pid, err := strconv.Atoi(owner)
		if !ok || err != nil || pid == os.Getpid() || processAlive(pid) {
			continue
		}
		sock := filepath.Join(dir, e.Name())
		ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
		_ = exec.CommandContext(ctx, "ssh", "-o", "ControlPath="+sock, "-O", "exit", "orphan").Run()
		cancel()
		_ = os.Remove(sock)
	}
}
