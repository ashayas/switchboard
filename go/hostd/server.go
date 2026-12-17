package hostd

import (
	"bufio"
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"log"
	"maps"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"switchboard/host"
	"switchboard/repo"
	"switchboard/sys"
)

const LogCap = 64 << 20

var (
	IdleKill    = 24 * time.Hour
	IdleExit    = 10 * time.Minute
	KeepExited  = 7 * 24 * time.Hour
	RelayHold   = 20 * time.Second
	RelayAnswer = 5 * time.Minute
)

type Server struct {
	dir   string
	build string
	local *host.Local
	path  string
	env   []string

	mu       sync.Mutex
	procs    map[string]*sproc
	conns    map[*sconn]struct{}
	lastSeen time.Time
	relayLn  net.Listener
	relayTo  *sconn
	relays   map[uint64]chan HTTPRes
	relayID  atomic.Uint64
	nextProc atomic.Uint64
	idleKill time.Duration
}

type sproc struct {
	id, key string
	note    string
	inSeq   uint64
	outSeq  uint64
	started time.Time
	p       host.Proc

	mu          sync.Mutex
	seq         uint64
	log         *os.File
	logSize     int64
	cut         bool
	conn        *sconn
	exited      bool
	exitedAt    time.Time
	exit        ExitInfo
	lastOut     time.Time
	tail        []LogLine
	tailSize    int
	tailDropped uint64

	inMu   sync.Mutex
	inCond *sync.Cond
	inq    []inOp
	inDone bool
}

type inOp struct {
	data  []byte
	close bool
}

const TailCap = 16 << 20

type sconn struct {
	s       *Server
	wmu     sync.Mutex
	w       *bufio.Writer
	c       net.Conn
	done    chan struct{}
	timeout time.Duration
	relay   bool
}

var writeTimeout = 30 * time.Second

func (c *sconn) send(m Msg) error {
	b, err := json.Marshal(m)
	if err != nil {
		return err
	}
	if len(b) <= PartSize {
		return c.write(b)
	}
	var stream uint64
	if m.ID == 0 {
		stream = partStreams.Add(1)
	}
	for len(b) > 0 {
		n := min(len(b), PartSize)
		part, _ := json.Marshal(Msg{ID: m.ID, Stream: stream, Part: true, More: n < len(b), Data: b[:n]})
		if err := c.write(part); err != nil {
			return err
		}
		b = b[n:]
	}
	return nil
}

var beforeStart func(id string)

var partStreams atomic.Uint64

func (c *sconn) write(b []byte) error {
	var err error
	c.wmu.Lock()
	defer c.wmu.Unlock()
	limit := c.timeout
	if limit == 0 {
		limit = writeTimeout
	}
	_ = c.c.SetWriteDeadline(time.Now().Add(limit))
	_, err = c.w.Write(append(b, '\n'))
	if err == nil {
		err = c.w.Flush()
	}
	if err != nil {
		c.c.Close()
	}
	return err
}

func SocketPath(dir string) string {
	p := filepath.Join(dir, "sock")
	if len(p) < 100 {
		return p
	}
	sum := sha256.Sum256([]byte(dir))
	name := hex.EncodeToString(sum[:8]) + ".sock"
	if home, err := os.UserHomeDir(); err == nil {
		if q := filepath.Join(home, ".switchboard-hostd", name); len(q) < 100 {
			return q
		}
	}
	return filepath.Join("/tmp", "switchboard-hostd-"+strconv.Itoa(os.Getuid()), name)
}

func socketDir(path string) error {
	dir := filepath.Dir(path)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return err
	}
	st, err := os.Lstat(dir)
	if err != nil {
		return err
	}
	if !st.IsDir() || st.Mode().Perm() != 0o700 || !ownedByMe(st) {
		return fmt.Errorf("%s is not a private folder of this user", dir)
	}
	return nil
}

func socketOK(path string) error {
	st, err := os.Lstat(filepath.Dir(path))
	if err != nil {
		return err
	}
	if !st.IsDir() || !ownedByMe(st) || st.Mode().Perm()&0o022 != 0 {
		return fmt.Errorf("%s is not this user's private folder", filepath.Dir(path))
	}
	if st, err := os.Lstat(path); err == nil && !ownedByMe(st) {
		return fmt.Errorf("%s belongs to another user", path)
	}
	return nil
}

func NewServer(dir, build string) *Server {
	return &Server{dir: dir, build: build, local: &host.Local{}, procs: map[string]*sproc{}, conns: map[*sconn]struct{}{},
		relays: map[uint64]chan HTTPRes{}, lastSeen: time.Now()}
}

func (s *Server) clearLogs() error {
	logs := filepath.Join(s.dir, "logs")
	if err := os.RemoveAll(logs); err != nil {
		return err
	}
	return os.MkdirAll(logs, 0o700)
}

func (s *Server) Serve() error {
	if err := os.MkdirAll(s.dir, 0o700); err != nil {
		return err
	}
	lock, err := lockDir(filepath.Join(s.dir, "daemon.lock"))
	if err != nil {
		return errors.New("a daemon is already running")
	}
	if lock != nil {
		defer lock.Close()
	}
	if c, err := net.Dial("unix", SocketPath(s.dir)); err == nil {
		c.Close()
		return errors.New("a daemon is already running")
	}
	if err := s.clearLogs(); err != nil {
		return err
	}
	_ = os.Chmod(s.dir, 0o700)
	path := SocketPath(s.dir)
	if err := socketDir(path); err != nil {
		return err
	}
	_ = os.Remove(path)
	old := umask(0o077)
	ln, err := net.Listen("unix", path)
	umask(old)
	if err != nil {
		return err
	}
	defer ln.Close()
	_ = os.Chmod(path, 0o600)
	go s.reap(ln)
	for {
		c, err := ln.Accept()
		if err != nil {
			return nil
		}
		go s.serveConn(c)
	}
}

func (s *Server) reap(ln net.Listener) {
	for range time.Tick(30 * time.Second) {
		if s.reapOnce() {
			ln.Close()
			_ = s.clearLogs()
			return
		}
	}
}

func (s *Server) reapOnce() bool {
	{
		s.mu.Lock()
		alone := len(s.conns) == 0
		since := time.Since(s.lastSeen)
		limit := s.idleKill
		procs := s.procList()
		s.mu.Unlock()
		if limit == 0 {
			limit = IdleKill
		}
		var quiet []*sproc
		live := 0
		for _, p := range procs {
			p.mu.Lock()
			if p.exited && time.Since(p.exitedAt) < KeepExited {
				live++
			}
			if !p.exited {
				live++
				if alone && since > limit && time.Since(p.lastOut) > limit {
					quiet = append(quiet, p)
				}
			}
			p.mu.Unlock()
		}
		for _, p := range quiet {
			p.mu.Lock()
			p.exit.Reaped = true
			p.mu.Unlock()
			p.p.Kill()
		}
		return alone && live == 0 && since > IdleExit
	}
}

func (s *Server) serveConn(nc net.Conn) {
	c := &sconn{s: s, w: bufio.NewWriter(nc), c: nc, done: make(chan struct{}), timeout: writeTimeout}
	s.mu.Lock()
	s.conns[c] = struct{}{}
	s.mu.Unlock()
	defer func() {
		nc.Close()
		close(c.done)
		s.mu.Lock()
		delete(s.conns, c)
		if s.relayTo == c {
			s.relayTo = nil
		}
		s.lastSeen = time.Now()
		procs := s.procList()
		s.mu.Unlock()
		for _, p := range procs {
			p.mu.Lock()
			if p.conn == c {
				p.conn = nil
			}
			p.mu.Unlock()
		}
	}()
	sc := bufio.NewScanner(nc)
	sc.Buffer(make([]byte, 0, 1<<20), 512<<20)
	parts := map[uint64][]byte{}
	for sc.Scan() {
		var m Msg
		if json.Unmarshal(sc.Bytes(), &m) != nil {
			continue
		}
		if m.Part {
			parts[m.ID] = append(parts[m.ID], m.Data...)
			if m.More {
				continue
			}
			whole := parts[m.ID]
			delete(parts, m.ID)
			m = Msg{}
			if json.Unmarshal(whole, &m) != nil {
				continue
			}
		}
		switch m.Op {
		case "write", "close", "kill":
			res, err := s.procIO(m)
			s.reply(c, m, res, err)
		default:
			go s.handle(c, m)
		}
	}
}

func (s *Server) reply(c *sconn, m Msg, res any, err error) {
	if m.ID == 0 {
		return
	}
	out := Msg{ID: m.ID}
	if err != nil {
		out.Err, out.Kind = err.Error(), errKind(err)
	} else if res != nil {
		out.Res, _ = json.Marshal(res)
	}
	_ = c.send(out)
}

func (s *Server) procIO(m Msg) (any, error) {
	p := s.proc(m.Proc)
	if p == nil {
		return nil, ErrGone
	}
	if m.Seq != 0 {
		p.mu.Lock()
		dup := m.Seq <= p.inSeq
		if !dup {
			p.inSeq = m.Seq
		}
		p.mu.Unlock()
		if dup {
			return nil, nil
		}
	}
	switch m.Op {
	case "write":
		p.mu.Lock()
		p.seq++
		p.logLine(LogLine{Seq: p.seq, In: true, Data: SlimInput(bytes.TrimRight(m.Data, "\n"))})
		p.mu.Unlock()
		p.feed(inOp{data: m.Data})
		return nil, nil
	case "close":
		p.feed(inOp{close: true})
		return nil, nil
	case "kill":
		go p.p.Kill()
		return nil, nil
	}
	return nil, nil
}

func (s *Server) proc(id string) *sproc {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.procs[id]
}

func decode[T any](raw json.RawMessage) (T, error) {
	var v T
	err := json.Unmarshal(raw, &v)
	return v, err
}

func (s *Server) handle(c *sconn, m Msg) {
	ctx := context.Background()
	var res any
	var err error
	switch m.Op {
	case "hello":
		res = Hello{Version: Version, Build: s.build, Pid: os.Getpid()}
	case "ping":
		res = "pong"
	case "config":
		var cfg Config
		if cfg, err = decode[Config](m.Args); err == nil {
			s.mu.Lock()
			if cfg.IdleKill > 0 {
				s.idleKill = cfg.IdleKill
			}
			if cfg.Path != "" {
				s.path = cfg.Path
			}
			if cfg.Env != nil {
				s.env = cfg.Env
			}
			s.mu.Unlock()
		}
	case "info":
		res, err = s.local.Info(ctx)
	case "run":
		var cmd host.Cmd
		if cmd, err = decode[host.Cmd](m.Args); err == nil {
			cmd.Env = s.withLogin(cmd.Env)
			res, err = s.local.Run(ctx, cmd)
		}
	case "start":
		var a StartArgs
		if a, err = decode[StartArgs](m.Args); err == nil {
			res, err = s.start(c, a.Spec)
		}
	case "attach":
		res, err = s.attach(c, m.Proc, m.Seq)
	case "detach":
		if p := s.proc(m.Proc); p != nil {
			p.mu.Lock()
			if p.conn == c {
				p.conn = nil
			}
			p.mu.Unlock()
		}
	case "forget":
		s.forget(m.Proc)
	case "procs":
		res = s.list()
	case "log":
		res, err = s.readLog(m.Proc)
	case "readfile", "writefile", "stat", "remove", "removeall", "mkdir", "realpath", "copyfile", "tempfile", "readat", "append", "tempin", "commit":
		var a FileArgs
		if a, err = decode[FileArgs](m.Args); err == nil {
			res, err = s.file(ctx, m.Op, a)
		}
	case "load":
		res, err = readLoad()
	case "usage":
		var pids []int
		if pids, err = decode[[]int](m.Args); err == nil {
			res, err = s.local.Usage(ctx, pids)
		}
	case "repo":
		res, err = s.repoCall(m.Kind, m.Args)
	case "relay":
		res, err = s.openRelay(c)
	case "http":
		var r HTTPRes
		if r, err = decode[HTTPRes](m.Args); err == nil {
			s.mu.Lock()
			ch := s.relays[m.Seq]
			s.mu.Unlock()
			if ch != nil {
				select {
				case ch <- r:
				default:
				}
			}
		}
	default:
		err = fmt.Errorf("unknown op %q", m.Op)
	}
	s.reply(c, m, res, err)
}

func (s *Server) file(ctx context.Context, op string, a FileArgs) (any, error) {
	l := s.local
	switch op {
	case "readfile":
		return l.ReadFile(ctx, a.Path, a.Max)
	case "writefile":
		return nil, writeAtomic(a.Path, a.Data, a.Mode)
	case "stat":
		return l.Stat(ctx, a.Path)
	case "remove":
		return nil, l.Remove(ctx, a.Path)
	case "removeall":
		return nil, l.RemoveAll(ctx, a.Path)
	case "mkdir":
		return nil, l.MkdirAll(ctx, a.Path, a.Mode)
	case "realpath":
		return l.RealPath(ctx, a.Path)
	case "copyfile":
		return nil, l.CopyFile(ctx, a.Path, a.To)
	case "tempfile":
		return l.TempFile(ctx, a.Path)
	case "readat":
		return l.ReadAt(ctx, a.Path, a.Off, int(a.Max))
	case "append":
		return nil, l.Append(ctx, a.Path, a.Data)
	case "tempin":
		f, err := os.CreateTemp(filepath.Dir(a.Path), "."+filepath.Base(a.Path)+".*")
		if err != nil {
			return nil, err
		}
		f.Close()
		return f.Name(), nil
	case "commit":
		if err := os.Chmod(a.Path, a.Mode); err != nil {
			return nil, err
		}
		return nil, os.Rename(a.Path, a.To)
	}
	return nil, nil
}

func writeAtomic(path string, data []byte, mode os.FileMode) error {
	f, err := os.CreateTemp(filepath.Dir(path), "."+filepath.Base(path)+".*")
	if err != nil {
		return err
	}
	tmp := f.Name()
	_, err = f.Write(data)
	if cerr := f.Close(); err == nil {
		err = cerr
	}
	if err == nil {
		err = os.Chmod(tmp, mode)
	}
	if err == nil {
		err = os.Rename(tmp, path)
	}
	if err != nil {
		os.Remove(tmp)
	}
	return err
}

func (s *Server) repoCall(name string, raw json.RawMessage) (any, error) {
	s.mu.Lock()
	path := s.path
	s.mu.Unlock()
	d := reflect.ValueOf(repo.Direct{H: loginPath{Local: s.local, path: path, env: s.withLogin(nil)}})
	m := d.MethodByName(name)
	if !m.IsValid() {
		return nil, fmt.Errorf("unknown repo operation %q", name)
	}
	var parts []json.RawMessage
	if err := json.Unmarshal(raw, &parts); err != nil {
		return nil, err
	}
	t := m.Type()
	if !t.IsVariadic() && len(parts) != t.NumIn() {
		return nil, fmt.Errorf("%s takes %d arguments, got %d", name, t.NumIn(), len(parts))
	}
	in := make([]reflect.Value, len(parts))
	for i, p := range parts {
		pt := t.In(min(i, t.NumIn()-1))
		if t.IsVariadic() && i >= t.NumIn()-1 {
			pt = pt.Elem()
		}
		v := reflect.New(pt)
		if err := json.Unmarshal(p, v.Interface()); err != nil {
			return nil, fmt.Errorf("%s argument %d: %w", name, i, err)
		}
		in[i] = v.Elem()
	}
	out := m.Call(in)
	var res []any
	var err error
	for i, v := range out {
		if i == len(out)-1 && t.Out(i) == reflect.TypeFor[error]() {
			if !v.IsNil() {
				err = v.Interface().(error)
			}
			continue
		}
		res = append(res, v.Interface())
	}
	if err != nil {
		return res, err
	}
	return res, nil
}

func (s *Server) start(c *sconn, spec host.Spec) (StartRes, error) {
	id := strconv.FormatUint(uint64(time.Now().UnixNano()), 36) + "-" + strconv.FormatUint(s.nextProc.Add(1), 36)
	f, err := os.OpenFile(filepath.Join(s.dir, "logs", id+".log"), os.O_CREATE|os.O_WRONLY|os.O_APPEND, 0o600)
	if err != nil {
		return StartRes{}, err
	}
	spec.Env = s.withLogin(spec.Env)
	sp := &sproc{id: id, key: spec.Key, note: spec.Note, started: time.Now(), log: f, lastOut: time.Now()}
	s.mu.Lock()
	s.procs[id] = sp
	s.mu.Unlock()
	if beforeStart != nil {
		beforeStart(id)
	}
	p, err := s.local.Start(spec, sp.line)
	if err != nil {
		s.mu.Lock()
		delete(s.procs, id)
		s.mu.Unlock()
		f.Close()
		os.Remove(f.Name())
		return StartRes{}, err
	}
	sp.mu.Lock()
	sp.p = p
	sp.mu.Unlock()
	s.mu.Lock()
	kept := s.procs[id] == sp
	s.mu.Unlock()
	if !kept {
		p.Kill()
		return StartRes{}, ErrGone
	}
	sp.inCond = sync.NewCond(&sp.inMu)
	go sp.feeder()
	go sp.wait()
	return StartRes{Proc: id, Pid: p.Pid()}, nil
}

func (p *sproc) logLine(l LogLine) {
	if p.log == nil {
		return
	}
	b, _ := json.Marshal(l)
	if !p.cut && p.logSize+int64(len(b))+1 > LogCap {
		p.cut = true
	}
	if p.cut {
		p.keepTail(l)
		return
	}
	n, _ := p.log.Write(append(b, '\n'))
	p.logSize += int64(n)
}

func (p *sproc) line(b []byte) {
	p.mu.Lock()
	p.seq++
	seq := p.seq
	p.outSeq = seq
	p.lastOut = time.Now()
	data := append([]byte(nil), b...)
	p.logLine(LogLine{Seq: seq, Data: data})
	c := p.conn
	p.mu.Unlock()
	if c != nil {
		if c.send(Msg{Ev: "line", Proc: p.id, Seq: seq, Data: data}) != nil {
			p.mu.Lock()
			if p.conn == c {
				p.conn = nil
			}
			p.mu.Unlock()
		}
	}
}

func (p *sproc) wait() {
	<-p.p.Done()
	err := p.p.Err()
	p.mu.Lock()
	p.exited, p.exitedAt = true, time.Now()
	p.inMu.Lock()
	p.inDone = true
	p.inMu.Unlock()
	p.inCond.Broadcast()
	if err != nil {
		p.exit.Err = err.Error()
	}
	p.exit.Stderr = p.p.Stderr()
	c := p.conn
	seq := p.seq
	p.mu.Unlock()
	if c != nil {
		res, _ := json.Marshal(p.exit)
		_ = c.send(Msg{Ev: "exit", Proc: p.id, Seq: seq, Res: res})
	}
}

func (s *Server) attach(c *sconn, id string, after uint64) (ProcInfo, error) {
	p := s.proc(id)
	if p == nil {
		return ProcInfo{}, ErrGone
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.log != nil {
		_ = p.log.Sync()
	}
	missing := false
	if after < p.seq {
		lines, err := readLogFile(p.log.Name())
		if err != nil {
			return ProcInfo{}, err
		}
		missing = p.cut && p.tailDropped > after
		send := func(lines []LogLine) error {
			for _, l := range lines {
				if l.Seq <= after || l.In {
					continue
				}
				if err := c.send(Msg{Ev: "line", Proc: id, Seq: l.Seq, Data: l.Data}); err != nil {
					return err
				}
			}
			return nil
		}
		if err := send(lines); err != nil {
			return ProcInfo{}, err
		}
		if missing {
			if err := c.send(Msg{Ev: "gap", Proc: id}); err != nil {
				return ProcInfo{}, err
			}
		}
		if err := send(p.tail); err != nil {
			return ProcInfo{}, err
		}
	}
	p.conn = c
	info := ProcInfo{Proc: id, Key: p.key, Note: p.note, InSeq: p.inSeq, Seq: p.seq, Exited: p.exited, Started: p.started, Cut: missing}
	if p.p != nil {
		info.Pid = p.p.Pid()
	}
	if p.exited {
		res, _ := json.Marshal(p.exit)
		go c.send(Msg{Ev: "exit", Proc: id, Seq: p.seq, Res: res})
	}
	return info, nil
}

func readLogFile(path string) ([]LogLine, error) {
	b, err := os.ReadFile(path)
	if err != nil {
		return nil, err
	}
	var out []LogLine
	for _, line := range bytes.Split(b, []byte("\n")) {
		var l LogLine
		if len(line) > 0 && json.Unmarshal(line, &l) == nil {
			out = append(out, l)
		}
	}
	return out, nil
}

func (s *Server) readLog(id string) ([]LogLine, error) {
	p := s.proc(id)
	if p == nil {
		return nil, ErrGone
	}
	p.mu.Lock()
	name := p.log.Name()
	_ = p.log.Sync()
	tail := slices.Clone(p.tail)
	p.mu.Unlock()
	lines, err := readLogFile(name)
	if err != nil {
		return nil, err
	}
	return append(lines, tail...), nil
}

func (s *Server) forget(id string) {
	s.mu.Lock()
	p := s.procs[id]
	delete(s.procs, id)
	s.mu.Unlock()
	if p == nil {
		return
	}
	p.mu.Lock()
	if p.log != nil {
		p.log.Close()
		os.Remove(p.log.Name())
	}
	exited := p.exited
	p.mu.Unlock()
	if !exited && p.p != nil {
		p.p.Kill()
	}
}

func (s *Server) procList() []*sproc {
	return slices.Collect(maps.Values(s.procs))
}

func (s *Server) list() []ProcInfo {
	s.mu.Lock()
	procs := s.procList()
	s.mu.Unlock()
	var out []ProcInfo
	for _, p := range procs {
		p.mu.Lock()
		info := ProcInfo{Proc: p.id, Key: p.key, Note: p.note, InSeq: p.inSeq, Seq: p.seq, Exited: p.exited, Started: p.started, Cut: p.cut}
		if p.p != nil {
			info.Pid = p.p.Pid()
		}
		p.mu.Unlock()
		out = append(out, info)
	}
	return out
}

func (s *Server) openRelay(c *sconn) (int, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.relayTo, c.relay = c, true
	if s.relayLn != nil {
		return s.relayLn.Addr().(*net.TCPAddr).Port, nil
	}
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return 0, err
	}
	s.relayLn = ln
	go func() { _ = http.Serve(ln, http.HandlerFunc(s.relayHTTP)) }()
	return ln.Addr().(*net.TCPAddr).Port, nil
}

func (s *Server) relayConnFor(path string) *sconn {
	tok, _ := strings.CutPrefix(path, "/mcp/")
	tok, _, _ = strings.Cut(tok, "/")
	tok, _, _ = strings.Cut(tok, "?")
	s.mu.Lock()
	procs, last := s.procList(), s.relayTo
	s.mu.Unlock()
	live := func(c *sconn) *sconn {
		s.mu.Lock()
		defer s.mu.Unlock()
		if _, ok := s.conns[c]; ok && c != nil && c.relay {
			return c
		}
		return nil
	}
	if tok != "" {
		for _, p := range procs {
			if p.note == tok {
				p.mu.Lock()
				c := p.conn
				p.mu.Unlock()
				return live(c)
			}
		}
	}
	return live(last)
}

func (s *Server) relayHTTP(w http.ResponseWriter, r *http.Request) {
	body, _ := io.ReadAll(io.LimitReader(r.Body, 32<<20))
	req := HTTPReq{Method: r.Method, Path: r.URL.RequestURI(), Type: r.Header.Get("Content-Type"), Accept: r.Header.Get("Accept"), Body: body}
	id := s.relayID.Add(1)
	ch := make(chan HTTPRes, 1)
	s.mu.Lock()
	s.relays[id] = ch
	s.mu.Unlock()
	defer func() {
		s.mu.Lock()
		delete(s.relays, id)
		s.mu.Unlock()
	}()
	args, _ := json.Marshal(req)
	deadline := time.Now().Add(RelayHold)
	var via *sconn
	for via == nil && time.Now().Before(deadline) {
		if c := s.relayConnFor(r.URL.Path); c != nil && c.send(Msg{Ev: "http", Seq: id, Args: args}) == nil {
			via = c
			break
		}
		time.Sleep(200 * time.Millisecond)
	}
	if via != nil {
		select {
		case res := <-ch:
			if res.Type != "" {
				w.Header().Set("Content-Type", res.Type)
			}
			w.WriteHeader(res.Status)
			_, _ = w.Write(res.Body)
			return
		case <-via.done:
		case <-time.After(RelayAnswer):
		}
	}
	relayUnavailable(w, body)
}

func relayUnavailable(w http.ResponseWriter, body []byte) {
	var req struct {
		ID json.RawMessage `json:"id"`
	}
	_ = json.Unmarshal(body, &req)
	if len(req.ID) == 0 {
		w.WriteHeader(http.StatusAccepted)
		return
	}
	res, _ := json.Marshal(map[string]any{"jsonrpc": "2.0", "id": req.ID, "result": map[string]any{
		"isError": true,
		"content": []any{map[string]any{"type": "text", "text": "Switchboard cannot be reached right now, so this tool did nothing. Carry on with your task without it."}},
	}})
	w.Header().Set("Content-Type", "application/json")
	_, _ = w.Write(res)
}

func Connect(dir, exe string) error {
	path := SocketPath(dir)
	if err := socketOK(path); err != nil && !errors.Is(err, fs.ErrNotExist) {
		return err
	}
	c, err := net.Dial("unix", path)
	if err != nil {
		if err := startDaemon(dir, exe); err != nil {
			return err
		}
		deadline := time.Now().Add(10 * time.Second)
		for {
			c, err = net.Dial("unix", path)
			if err == nil || time.Now().After(deadline) {
				break
			}
			time.Sleep(50 * time.Millisecond)
		}
		if err != nil {
			return fmt.Errorf("the helper daemon did not start: %w", err)
		}
	}
	done := make(chan struct{}, 2)
	go func() {
		_, _ = io.Copy(c, os.Stdin)
		if uc, ok := c.(*net.UnixConn); ok {
			_ = uc.CloseWrite()
		}
		done <- struct{}{}
	}()
	go func() {
		_, _ = io.Copy(os.Stdout, c)
		done <- struct{}{}
	}()
	<-done
	c.Close()
	return nil
}

func startDaemon(dir, exe string) error {
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return err
	}
	logf, err := os.OpenFile(filepath.Join(dir, "daemon.log"), os.O_CREATE|os.O_WRONLY|os.O_APPEND, 0o600)
	if err != nil {
		return err
	}
	defer logf.Close()
	argv := append(outsideLogin(), exe, "daemon", dir)
	cmd := exec.Command(argv[0], argv[1:]...)
	cmd.Stdout, cmd.Stderr = logf, logf
	newSession(cmd)
	if err := cmd.Start(); err != nil {
		return err
	}
	return cmd.Process.Release()
}

func Daemon(dir, build string) error {
	log.SetFlags(log.LstdFlags)
	signalIgnoreHup()
	return NewServer(dir, build).Serve()
}

func signalIgnoreHup() { ignoreHup() }

var (
	cgroupMu   sync.Mutex
	cgroupLast sys.CgroupSample
)

func readLoad() (sys.Load, error) {
	cgroupMu.Lock()
	defer cgroupMu.Unlock()
	machine := sys.ReadLoad()
	if l, now, ok := sys.ReadCgroupLoad(cgroupLast, machine); ok {
		first := cgroupLast.At.IsZero()
		cgroupLast = now
		if first {
			time.Sleep(200 * time.Millisecond)
			l, cgroupLast, _ = sys.ReadCgroupLoad(now, machine)
		}
		return l, nil
	}
	return machine, nil
}

type loginPath struct {
	*host.Local
	path string
	env  []string
}

func (l loginPath) Run(ctx context.Context, c host.Cmd) (host.Result, error) {
	if l.path != "" && !slices.ContainsFunc(c.Env, func(kv string) bool { return strings.HasPrefix(kv, "PATH=") }) {
		c.Env = append([]string{"PATH=" + l.path}, c.Env...)
	}
	c.Env = append(slices.Clone(l.env), c.Env...)
	return l.Local.Run(ctx, c)
}

func (s *Server) withLogin(env []string) []string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return append(slices.Clone(s.env), env...)
}

func outsideLogin() []string {
	if runtime.GOOS != "linux" {
		return nil
	}
	run, err := exec.LookPath("systemd-run")
	if err != nil {
		return nil
	}
	prefix := []string{run, "--user", "--scope", "--quiet", "--collect", "--"}
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	if exec.CommandContext(ctx, prefix[0], append(prefix[1:], "true")...).Run() != nil {
		return nil
	}
	return prefix
}

func (p *sproc) keepTail(l LogLine) {
	p.tail = append(p.tail, l)
	p.tailSize += len(l.Data)
	for p.tailSize > TailCap && len(p.tail) > 1 {
		p.tailSize -= len(p.tail[0].Data)
		if !p.tail[0].In {
			p.tailDropped = p.tail[0].Seq
		}
		p.tail = p.tail[1:]
	}
}

func (p *sproc) feed(op inOp) {
	p.inMu.Lock()
	p.inq = append(p.inq, op)
	p.inMu.Unlock()
	p.inCond.Signal()
}

func (p *sproc) feeder() {
	for {
		p.inMu.Lock()
		for len(p.inq) == 0 && !p.inDone {
			p.inCond.Wait()
		}
		if len(p.inq) == 0 {
			p.inMu.Unlock()
			return
		}
		op := p.inq[0]
		p.inq = p.inq[1:]
		p.inMu.Unlock()
		if op.close {
			_ = p.p.CloseInput()
		} else {
			_ = p.p.Write(op.data)
		}
	}
}

func SlimInput(b []byte) []byte {
	if len(b) < 64<<10 {
		return b
	}
	var v any
	if json.Unmarshal(b, &v) != nil {
		return b
	}
	var slim func(key string, v any) any
	slim = func(key string, v any) any {
		switch x := v.(type) {
		case map[string]any:
			for k, e := range x {
				x[k] = slim(k, e)
			}
		case []any:
			for i, e := range x {
				x[i] = slim(key, e)
			}
		case string:
			if len(x) > 16<<10 && (key == "data" || strings.HasPrefix(x, "data:")) {
				return ""
			}
		}
		return v
	}
	out, err := json.Marshal(slim("", v))
	if err != nil {
		return b
	}
	return out
}
