package hostd

import (
	"bufio"
	"bytes"
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"log"
	"maps"
	"net/http"
	"net/url"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"switchboard/host"
	"switchboard/repo"
	"switchboard/sys"
)

type Dialer func(ctx context.Context) (io.ReadWriteCloser, error)

type client struct {
	rw   io.ReadWriteCloser
	wmu  sync.Mutex
	w    *bufio.Writer
	mu   sync.Mutex
	next uint64
	wait map[uint64]chan Msg
	acks map[uint64]func(Msg)
	done chan struct{}
}

func newClient(rw io.ReadWriteCloser, onEvent func(Msg)) *client {
	c := &client{rw: rw, w: bufio.NewWriter(rw), wait: map[uint64]chan Msg{}, acks: map[uint64]func(Msg){}, done: make(chan struct{})}
	go func() {
		defer close(c.done)
		sc := bufio.NewScanner(rw)
		sc.Buffer(make([]byte, 0, 1<<20), 512<<20)
		parts := map[uint64][]byte{}
		for sc.Scan() {
			var m Msg
			if json.Unmarshal(sc.Bytes(), &m) != nil {
				continue
			}
			if m.Part {
				key := m.ID
				if m.Stream != 0 {
					key = m.Stream | 1<<63
				}
				parts[key] = append(parts[key], m.Data...)
				if m.More {
					continue
				}
				whole := parts[key]
				delete(parts, key)
				m = Msg{}
				if json.Unmarshal(whole, &m) != nil {
					continue
				}
			}
			if m.Ev != "" {
				onEvent(m)
				continue
			}
			c.mu.Lock()
			ch := c.wait[m.ID]
			ack := c.acks[m.ID]
			delete(c.wait, m.ID)
			delete(c.acks, m.ID)
			c.mu.Unlock()
			if ch != nil {
				ch <- m
			}
			if ack != nil {
				ack(m)
			}
		}
	}()
	return c
}

func (c *client) send(m Msg) error {
	b, err := json.Marshal(m)
	if err != nil {
		return err
	}
	if len(b) <= PartSize || m.ID == 0 {
		return c.write(b)
	}
	for len(b) > 0 {
		n := min(len(b), PartSize)
		part, _ := json.Marshal(Msg{ID: m.ID, Part: true, More: n < len(b), Data: b[:n]})
		if err := c.write(part); err != nil {
			return err
		}
		b = b[n:]
	}
	return nil
}

func (c *client) write(b []byte) error {
	c.wmu.Lock()
	defer c.wmu.Unlock()
	if _, err := c.w.Write(append(b, '\n')); err != nil {
		return err
	}
	return c.w.Flush()
}

func (c *client) sendAck(m Msg, done func(Msg)) error {
	c.mu.Lock()
	c.next++
	m.ID = c.next
	c.acks[m.ID] = done
	c.mu.Unlock()
	if err := c.send(m); err != nil {
		c.mu.Lock()
		delete(c.acks, m.ID)
		c.mu.Unlock()
		return err
	}
	return nil
}

func (c *client) call(ctx context.Context, m Msg, res any) error {
	ch := make(chan Msg, 1)
	c.mu.Lock()
	c.next++
	m.ID = c.next
	c.wait[m.ID] = ch
	c.mu.Unlock()
	drop := func() {
		c.mu.Lock()
		delete(c.wait, m.ID)
		c.mu.Unlock()
	}
	if err := c.send(m); err != nil {
		drop()
		return host.ErrOffline
	}
	select {
	case r := <-ch:
		if r.Err != "" {
			return kindErr(r.Kind, r.Err)
		}
		if res != nil && len(r.Res) > 0 {
			return json.Unmarshal(r.Res, res)
		}
		return nil
	case <-c.done:
		drop()
		return host.ErrOffline
	case <-ctx.Done():
		drop()
		return ctx.Err()
	}
}

type Host struct {
	name     string
	dial     Dialer
	beat     time.Duration
	Base     host.Host
	Build    string
	IdleKill time.Duration

	mu        sync.Mutex
	c         *client
	daemon    string
	state     host.State
	lastErr   string
	info      *host.Info
	procs     map[string]*cproc
	watchers  []func(host.State)
	relayTo   int
	relayAt   int
	closed    bool
	suspended bool
	started   bool
	retry     chan struct{}
}

func NewHost(name string, base host.Host, build string, dial Dialer) *Host {
	return &Host{name: name, Base: base, Build: build, dial: dial, beat: HeartbeatEvery, state: host.Unreachable, procs: map[string]*cproc{}, retry: make(chan struct{}, 1)}
}

func (h *Host) Name() string  { return h.name }
func (h *Host) IsLocal() bool { return false }

func (h *Host) State() host.State {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.state
}

func (h *Host) LastError() string {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.lastErr
}

func (h *Host) Target() string {
	if t, ok := h.Base.(interface{ Target() string }); ok {
		return t.Target()
	}
	return h.name
}

func (h *Host) Terminal(script string) string {
	if t, ok := h.Base.(interface{ Terminal(string) string }); ok {
		return t.Terminal(script)
	}
	argv := []string{"ssh", "-t", h.Target()}
	if script != "" {
		argv = append(argv, host.RemoteCommand(script))
	}
	return host.Line(argv)
}

func (h *Host) OnState(fn func(host.State)) {
	h.mu.Lock()
	h.watchers = append(h.watchers, fn)
	h.mu.Unlock()
}

func (h *Host) setState(st host.State, why string) {
	h.mu.Lock()
	changed := h.state != st
	h.state = st
	if why != "" || st == host.Connected {
		h.lastErr = why
	}
	ws := append([]func(host.State){}, h.watchers...)
	h.mu.Unlock()
	if changed {
		for _, fn := range ws {
			fn(st)
		}
	}
}

func (h *Host) Begin() {
	h.mu.Lock()
	if h.started {
		h.mu.Unlock()
		return
	}
	h.started = true
	h.mu.Unlock()
	go h.keep()
}

func (h *Host) Reconnect() {
	if r, ok := h.Base.(interface{ Reconnect() }); ok {
		r.Reconnect()
	}
	select {
	case h.retry <- struct{}{}:
	default:
	}
}

func (h *Host) Close() {
	h.mu.Lock()
	h.closed = true
	c := h.c
	h.mu.Unlock()
	if c != nil {
		c.rw.Close()
	}
	if b, ok := h.Base.(host.Closer); ok {
		b.Close()
	}
	h.Reconnect()
}

const IdleReason = host.IdleReason

func (h *Host) keep() {
	wait := time.Second
	for {
		h.mu.Lock()
		closed, suspended := h.closed, h.suspended
		h.mu.Unlock()
		if closed {
			h.setState(host.Unreachable, "disconnected")
			return
		}
		if suspended {
			h.setState(host.Unreachable, IdleReason)
			<-h.retry
			continue
		}
		ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
		c, err := h.connect(ctx)
		cancel()
		if err == nil {
			wait = time.Second
			go heartbeat(c, h.beat)
			<-c.done
			h.mu.Lock()
			if h.c == c {
				h.c, h.relayAt = nil, 0
			}
			h.mu.Unlock()
			h.setState(host.Unreachable, "the connection to the helper dropped")
			continue
		}
		h.setState(host.Unreachable, host.Redact(err.Error()))
		select {
		case <-time.After(wait):
		case <-h.retry:
		}
		wait = min(wait*2, time.Minute)
	}
}

func (h *Host) connect(ctx context.Context) (*client, error) {
	h.setState(host.Connecting, "")
	rw, err := h.dial(ctx)
	if err != nil {
		return nil, err
	}
	c := newClient(rw, h.event)
	var hello Hello
	hctx, hcancel := context.WithTimeout(ctx, 2*h.beat)
	err = c.call(hctx, Msg{Op: "hello"}, &hello)
	hcancel()
	if err != nil {
		rw.Close()
		return nil, fmt.Errorf("the helper did not answer: %w", err)
	}
	if hello.Version != Version || (h.Build != "" && hello.Build != h.Build) {
		rw.Close()
		return nil, fmt.Errorf("the helper is build %s, protocol %d; this Switchboard needs %s, protocol %d", hello.Build, hello.Version, h.Build, Version)
	}
	h.mu.Lock()
	idleKill := h.IdleKill
	h.mu.Unlock()
	if idleKill > 0 {
		args, _ := json.Marshal(Config{IdleKill: idleKill})
		_ = c.call(ctx, Msg{Op: "config", Args: args}, nil)
	}
	var info host.Info
	if err := c.call(ctx, Msg{Op: "info"}, &info); err != nil {
		rw.Close()
		return nil, err
	}
	if base, err := h.Base.Info(ctx); err == nil {
		if base.Path != "" {
			info.Path = base.Path
		}
		info.Env = base.Env
	}
	if info.Path != "" || len(info.Env) > 0 {
		args, _ := json.Marshal(Config{Path: info.Path, Env: info.Env})
		if err := c.call(ctx, Msg{Op: "config", Args: args}, nil); err != nil {
			rw.Close()
			return nil, err
		}
	}
	h.mu.Lock()
	marks := slices.Collect(maps.Values(h.procs))
	h.mu.Unlock()
	for _, p := range marks {
		p.detached()
	}
	h.mu.Lock()
	h.c, h.info, h.daemon = c, &info, hello.Build
	relay := h.relayTo
	procs := make([]*cproc, 0, len(h.procs))
	for _, p := range h.procs {
		procs = append(procs, p)
	}
	h.mu.Unlock()
	if relay != 0 {
		if _, err := h.openRelay(ctx, c, relay); err != nil {
			log.Printf("helper relay on %s: %v", h.name, err)
		}
	}
	for _, p := range procs {
		actx, cancel := context.WithTimeout(context.Background(), AttachTimeout)
		err := p.reattach(actx, c)
		cancel()
		if err != nil {
			return nil, fmt.Errorf("attach %s: %w", p.id, err)
		}
	}
	h.setState(host.Connected, "")
	return c, nil
}

func (h *Host) client() *client {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.c
}

func (h *Host) call(ctx context.Context, m Msg, res any) error {
	c := h.client()
	if c == nil {
		return host.ErrOffline
	}
	return c.call(ctx, m, res)
}

func (h *Host) event(m Msg) {
	switch m.Ev {
	case "line", "exit":
		h.mu.Lock()
		p := h.procs[m.Proc]
		h.mu.Unlock()
		if p != nil {
			p.event(m)
		}
	case "http":
		go h.relayed(m)
	}
}

func (h *Host) Info(ctx context.Context) (host.Info, error) {
	h.mu.Lock()
	info := h.info
	h.mu.Unlock()
	if info != nil {
		return *info, nil
	}
	return host.Info{}, host.ErrOffline
}

func (h *Host) path() string {
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.info != nil {
		return h.info.Path
	}
	return ""
}

func (h *Host) withPath(env []string) []string {
	p := h.path()
	if p == "" {
		return env
	}
	return append([]string{"PATH=" + p}, env...)
}

func (h *Host) Run(ctx context.Context, c host.Cmd) (host.Result, error) {
	c.Env = h.withPath(c.Env)
	args, _ := json.Marshal(c)
	var r host.Result
	err := h.call(ctx, Msg{Op: "run", Args: args}, &r)
	return r, err
}

func (h *Host) file(ctx context.Context, op string, a FileArgs, res any) error {
	args, _ := json.Marshal(a)
	err := h.call(ctx, Msg{Op: op, Args: args}, res)
	var pe *fs.PathError
	if errors.As(err, &pe) {
		pe.Path = a.Path
	}
	return err
}

func (h *Host) ReadFile(ctx context.Context, path string, max int64) ([]byte, error) {
	var out []byte
	for {
		n := host.ChunkSize
		if max > 0 {
			left := max - int64(len(out))
			if left <= 0 {
				return out, nil
			}
			n = int(min(int64(n), left))
		}
		b, err := h.ReadAt(ctx, path, int64(len(out)), n)
		if err != nil {
			return nil, err
		}
		out = append(out, b...)
		if len(b) < n {
			return out, nil
		}
	}
}

func (h *Host) WriteFile(ctx context.Context, path string, data []byte, mode fs.FileMode) error {
	var tmp string
	if err := h.file(ctx, "tempin", FileArgs{Path: path}, &tmp); err != nil {
		return err
	}
	for off := 0; off < len(data); off += host.ChunkSize {
		if err := h.Append(ctx, tmp, data[off:min(off+host.ChunkSize, len(data))]); err != nil {
			_ = h.Remove(ctx, tmp)
			return err
		}
	}
	if err := h.file(ctx, "commit", FileArgs{Path: tmp, To: path, Mode: mode}, nil); err != nil {
		_ = h.Remove(ctx, tmp)
		return err
	}
	return nil
}

func (h *Host) ReadAt(ctx context.Context, path string, off int64, n int) ([]byte, error) {
	var b []byte
	err := h.file(ctx, "readat", FileArgs{Path: path, Off: off, Max: int64(n)}, &b)
	return b, err
}

func (h *Host) Append(ctx context.Context, path string, data []byte) error {
	return h.file(ctx, "append", FileArgs{Path: path, Data: data}, nil)
}

func (h *Host) Stat(ctx context.Context, path string) (host.FileInfo, error) {
	var fi host.FileInfo
	err := h.file(ctx, "stat", FileArgs{Path: path}, &fi)
	return fi, err
}

func (h *Host) Remove(ctx context.Context, path string) error {
	return h.file(ctx, "remove", FileArgs{Path: path}, nil)
}

func (h *Host) RemoveAll(ctx context.Context, path string) error {
	return h.file(ctx, "removeall", FileArgs{Path: path}, nil)
}

func (h *Host) MkdirAll(ctx context.Context, path string, mode fs.FileMode) error {
	return h.file(ctx, "mkdir", FileArgs{Path: path, Mode: mode}, nil)
}

func (h *Host) RealPath(ctx context.Context, path string) (string, error) {
	var s string
	err := h.file(ctx, "realpath", FileArgs{Path: path}, &s)
	return s, err
}

func (h *Host) CopyFile(ctx context.Context, src, dst string) error {
	return h.file(ctx, "copyfile", FileArgs{Path: src, To: dst}, nil)
}

func (h *Host) TempFile(ctx context.Context, prefix string) (string, error) {
	var s string
	err := h.file(ctx, "tempfile", FileArgs{Path: prefix}, &s)
	return s, err
}

func (h *Host) Load(ctx context.Context) (sys.Load, error) {
	var l sys.Load
	err := h.call(ctx, Msg{Op: "load"}, &l)
	return l, err
}

func (h *Host) Usage(ctx context.Context, pids []int) (map[int]sys.Usage, error) {
	args, _ := json.Marshal(pids)
	var u map[int]sys.Usage
	err := h.call(ctx, Msg{Op: "usage", Args: args}, &u)
	return u, err
}

func (h *Host) Procs(ctx context.Context) ([]ProcInfo, error) {
	var out []ProcInfo
	err := h.call(ctx, Msg{Op: "procs"}, &out)
	return out, err
}

func (h *Host) Log(ctx context.Context, proc string) ([]LogLine, error) {
	var out []LogLine
	err := h.call(ctx, Msg{Op: "log", Proc: proc}, &out)
	return out, err
}

func (h *Host) Relay(ctx context.Context, port int) (int, error) {
	c := h.client()
	if c == nil {
		return 0, host.ErrOffline
	}
	h.mu.Lock()
	h.relayTo = port
	at := h.relayAt
	h.mu.Unlock()
	if at != 0 {
		return at, nil
	}
	return h.openRelay(ctx, c, port)
}

func (h *Host) openRelay(ctx context.Context, c *client, port int) (int, error) {
	var at int
	if err := c.call(ctx, Msg{Op: "relay"}, &at); err != nil {
		return 0, err
	}
	h.mu.Lock()
	h.relayAt = at
	h.mu.Unlock()
	return at, nil
}

var relayClient = &http.Client{Timeout: 5 * time.Minute}

func (h *Host) relayed(m Msg) {
	var req HTTPReq
	if json.Unmarshal(m.Args, &req) != nil {
		return
	}
	h.mu.Lock()
	port := h.relayTo
	h.mu.Unlock()
	res := HTTPRes{Status: http.StatusBadGateway}
	if target, err := relayURL(port, req.Path); err != nil {
		res = HTTPRes{Status: http.StatusBadRequest}
	} else if port != 0 {
		r, err := http.NewRequest(req.Method, target, bytes.NewReader(req.Body))
		if err == nil {
			if req.Type != "" {
				r.Header.Set("Content-Type", req.Type)
			}
			if req.Accept != "" {
				r.Header.Set("Accept", req.Accept)
			}
			if resp, err := relayClient.Do(r); err == nil {
				body, _ := io.ReadAll(io.LimitReader(resp.Body, 32<<20))
				resp.Body.Close()
				res = HTTPRes{Status: resp.StatusCode, Type: resp.Header.Get("Content-Type"), Body: body}
			}
		}
	}
	args, _ := json.Marshal(res)
	if c := h.client(); c != nil {
		_ = c.send(Msg{Op: "http", Seq: m.Seq, Args: args})
	}
}

func (h *Host) Repo() repo.Ops { return rpcOps{h} }

func (h *Host) Start(s host.Spec, onLine func([]byte)) (host.Proc, error) {
	s.Env = h.withPath(s.Env)
	if s.Key == "" {
		s.Key = newKey()
	} else {
		s.Key += "-" + newKey()
	}
	args, _ := json.Marshal(StartArgs{Spec: s})
	c := h.client()
	if c == nil {
		return nil, host.ErrOffline
	}
	p := &cproc{h: h, onLine: onLine, done: make(chan struct{})}
	ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
	defer cancel()
	var res StartRes
	if err := c.call(ctx, Msg{Op: "start", Args: args}, &res); err != nil {
		go h.endStray(s.Key)
		return nil, err
	}
	p.id, p.pid = res.Proc, res.Pid
	h.mu.Lock()
	h.procs[p.id] = p
	h.mu.Unlock()
	go func() {
		ctx, cancel := context.WithTimeout(context.Background(), AttachTimeout)
		defer cancel()
		_ = p.reattach(ctx, c)
	}()
	return p, nil
}

func (h *Host) Adopt(ctx context.Context, id string, seq uint64, onProc func(host.Proc), onLine func([]byte)) (host.Proc, ProcInfo, error) {
	c := h.client()
	if c == nil {
		return nil, ProcInfo{}, host.ErrOffline
	}
	p := &cproc{h: h, id: id, onLine: onLine, done: make(chan struct{}), seq: seq}
	h.mu.Lock()
	h.procs[id] = p
	h.mu.Unlock()
	if onProc != nil {
		onProc(p)
	}
	info, err := p.attach(ctx, c)
	if err != nil {
		h.mu.Lock()
		delete(h.procs, id)
		h.mu.Unlock()
		return nil, info, err
	}
	p.mu.Lock()
	p.pid = info.Pid
	p.mu.Unlock()
	p.resume(c, info)
	return p, info, nil
}

func (h *Host) Detach() {
	h.mu.Lock()
	h.procs = map[string]*cproc{}
	c := h.c
	h.mu.Unlock()
	if c != nil {
		c.rw.Close()
	}
}

type cproc struct {
	h      *Host
	id     string
	onLine func([]byte)

	dmu      sync.Mutex
	smu      sync.Mutex
	mu       sync.Mutex
	pid      int
	seq      uint64
	wseq     uint64
	sent     []Msg
	queue    []Msg
	attached bool
	done     chan struct{}
	ended    bool
	err      error
	stderr   string
	lost     bool
	reaped   bool
}

func (p *cproc) ID() string { return p.id }

func (p *cproc) Ref() string {
	p.mu.Lock()
	h := p.h
	p.mu.Unlock()
	return h.DaemonBuild() + ":" + p.id
}

func (p *cproc) Seq() uint64 {
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.seq
}

func (p *cproc) event(m Msg) {
	p.dmu.Lock()
	defer p.dmu.Unlock()
	p.mu.Lock()
	switch m.Ev {
	case "line":
		if m.Seq <= p.seq || p.ended {
			p.mu.Unlock()
			return
		}
		p.seq = m.Seq
		p.mu.Unlock()
		p.onLine(m.Data)
	case "gap":
		ended := p.ended
		p.mu.Unlock()
		if !ended {
			p.onLine(nil)
		}
	case "exit":
		if p.ended {
			p.mu.Unlock()
			return
		}
		var e ExitInfo
		_ = json.Unmarshal(m.Res, &e)
		if e.Err != "" {
			p.err = errors.New(e.Err)
		}
		p.stderr, p.reaped = e.Stderr, e.Reaped
		p.end()
		p.mu.Unlock()
		if c := p.h.client(); c != nil {
			_ = c.send(Msg{Op: "forget", Proc: p.id})
		}
	default:
		p.mu.Unlock()
	}
}

func (p *cproc) end() {
	if p.ended {
		return
	}
	p.ended = true
	close(p.done)
	p.h.mu.Lock()
	if p.h.procs[p.id] == p {
		delete(p.h.procs, p.id)
	}
	p.h.mu.Unlock()
}

func (p *cproc) attach(ctx context.Context, c *client) (ProcInfo, error) {
	p.mu.Lock()
	seq := p.seq
	p.mu.Unlock()
	var info ProcInfo
	err := c.call(ctx, Msg{Op: "attach", Proc: p.id, Seq: seq}, &info)
	return info, err
}

func (p *cproc) reattach(ctx context.Context, c *client) error {
	info, err := p.attach(ctx, c)
	linkFailed := errors.Is(err, host.ErrOffline) || errors.Is(err, context.DeadlineExceeded) || errors.Is(err, context.Canceled)
	if errors.Is(err, ErrGone) || err != nil && !linkFailed {
		p.mu.Lock()
		p.lost = true
		p.end()
		p.mu.Unlock()
		return nil
	}
	if err != nil {
		c.rw.Close()
		return err
	}
	p.resume(c, info)
	return nil
}

var AttachTimeout = 30 * time.Minute

func (p *cproc) resume(c *client, info ProcInfo) {
	p.smu.Lock()
	defer p.smu.Unlock()
	p.mu.Lock()
	if p.wseq < info.InSeq {
		p.wseq = info.InSeq
	}
	var again []Msg
	for _, m := range p.sent {
		if m.Seq > info.InSeq {
			again = append(again, m)
		}
	}
	again = append(again, p.queue...)
	p.sent, p.queue = nil, nil
	p.mu.Unlock()
	for i, m := range again {
		if !p.send(c, m) {
			p.mu.Lock()
			p.queue = append(slices.Clone(again[i+1:]), p.queue...)
			p.mu.Unlock()
			return
		}
	}
	p.mu.Lock()
	p.attached = true
	p.mu.Unlock()
}

func (p *cproc) send(c *client, m Msg) bool {
	p.mu.Lock()
	if m.Seq == 0 {
		p.wseq++
		m.Seq = p.wseq
	}
	p.sent = append(p.sent, m)
	p.mu.Unlock()
	err := c.sendAck(m, func(r Msg) {
		if r.Err != "" && r.Kind != kindGone {
			return
		}
		p.mu.Lock()
		p.sent = slices.DeleteFunc(p.sent, func(x Msg) bool { return x.Seq <= m.Seq })
		p.mu.Unlock()
	})
	return err == nil
}

func (p *cproc) detached() {
	p.mu.Lock()
	p.attached = false
	p.mu.Unlock()
}

func (p *cproc) ioOp(m Msg) error {
	m.Proc = p.id
	p.smu.Lock()
	defer p.smu.Unlock()
	p.mu.Lock()
	if p.ended {
		p.mu.Unlock()
		return errors.New("the process exited")
	}
	c := p.h.client()
	if c == nil || !p.attached || len(p.queue) > 0 {
		p.queue = append(p.queue, m)
		p.mu.Unlock()
		return nil
	}
	p.mu.Unlock()
	p.send(c, m)
	return nil
}

func (p *cproc) Write(line []byte) error { return p.ioOp(Msg{Op: "write", Data: line}) }
func (p *cproc) CloseInput() error       { return p.ioOp(Msg{Op: "close"}) }
func (p *cproc) Kill()                   { _ = p.ioOp(Msg{Op: "kill"}) }
func (p *cproc) Done() <-chan struct{}   { return p.done }

func (p *cproc) Err() error {
	<-p.done
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.err
}

func (p *cproc) Stderr() string {
	p.mu.Lock()
	defer p.mu.Unlock()
	return host.Redact(p.stderr)
}

func (p *cproc) Pid() int {
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.pid
}

func (p *cproc) Lost() bool {
	<-p.done
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.lost
}

type rpcOps struct{ h *Host }

func (o rpcOps) do(name string, res []any, args ...any) error {
	raw, _ := json.Marshal(args)
	var parts []json.RawMessage
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Minute)
	defer cancel()
	err := o.h.call(ctx, Msg{Op: "repo", Kind: name, Args: raw}, &parts)
	for i := range res {
		if i < len(parts) {
			_ = json.Unmarshal(parts[i], res[i])
		}
	}
	return err
}

func (o rpcOps) Git(dir string, env []string, args ...string) (string, error) {
	var out string
	all := append([]any{dir, env}, anys(args)...)
	err := o.do("Git", []any{&out}, all...)
	return out, err
}

func anys(ss []string) []any {
	out := make([]any, len(ss))
	for i, s := range ss {
		out[i] = s
	}
	return out
}

func (o rpcOps) Root(dir string) string {
	var s string
	_ = o.do("Root", []any{&s}, dir)
	return s
}

func (o rpcOps) Top(dir string) (string, error) {
	var s string
	err := o.do("Top", []any{&s}, dir)
	return s, err
}

func (o rpcOps) Branch(dir string) (string, error) {
	var s string
	err := o.do("Branch", []any{&s}, dir)
	return s, err
}

func (o rpcOps) UpstreamRef(dir string) string {
	var s string
	_ = o.do("UpstreamRef", []any{&s}, dir)
	return s
}

func (o rpcOps) AddWorktree(dir, home, name, base string) (repo.Added, error) {
	var a repo.Added
	err := o.do("AddWorktree", []any{&a}, dir, home, name, base)
	return a, err
}

func (o rpcOps) Bases(dir string) (repo.Bases, error) {
	var b repo.Bases
	err := o.do("Bases", []any{&b}, dir)
	return b, err
}

func (o rpcOps) SetupWorktree(in repo.SetupIn) repo.SetupOut {
	var s repo.SetupOut
	if err := o.do("SetupWorktree", []any{&s}, in); err != nil {
		return repo.SetupOut{Err: err.Error()}
	}
	return s
}

func (o rpcOps) Leftovers(w repo.Worktree) (string, error) {
	var s string
	err := o.do("Leftovers", []any{&s}, w)
	return s, err
}

func (o rpcOps) Conflicts(w repo.Worktree) ([]string, error) {
	var s []string
	err := o.do("Conflicts", []any{&s}, w)
	return s, err
}

func (o rpcOps) RemoveWorktree(w repo.Worktree) error { return o.do("RemoveWorktree", nil, w) }

func (o rpcOps) Checkpoint(dir, ref string) (string, error) {
	var s string
	err := o.do("Checkpoint", []any{&s}, dir, ref)
	return s, err
}

func (o rpcOps) Restore(dir, sha string) error { return o.do("Restore", nil, dir, sha) }

func (o rpcOps) DropCheckpoints(dir, id string) { _ = o.do("DropCheckpoints", nil, dir, id) }

func (o rpcOps) Changes(dir string, checkpoints []string, max int) (repo.Patch, error) {
	var p repo.Patch
	err := o.do("Changes", []any{&p}, dir, checkpoints, max)
	return p, err
}

func (o rpcOps) Show(top, spec string) (string, error) {
	var s string
	err := o.do("Show", []any{&s}, top, spec)
	return s, err
}

func (o rpcOps) Work(in repo.WorkIn) repo.WorkOut {
	var w repo.WorkOut
	if err := o.do("Work", []any{&w}, in); err != nil {
		return repo.WorkOut{Files: []repo.FileWork{}, Err: "could not check: " + err.Error()}
	}
	return w
}

func (o rpcOps) HashEdits(cwd string, paths []string) map[string]string {
	var m map[string]string
	_ = o.do("HashEdits", []any{&m}, cwd, paths)
	return m
}

func (o rpcOps) Files(dir string) []string {
	var s []string
	_ = o.do("Files", []any{&s}, dir)
	return s
}

func (o rpcOps) Policy(dir string) (string, []byte, error) {
	var root string
	var b []byte
	err := o.do("Policy", []any{&root, &b}, dir)
	return root, b, err
}

func (o rpcOps) BundleFile(dir string, refs []string) (string, error) {
	var p string
	err := o.do("BundleFile", []any{&p}, dir, refs)
	return p, err
}

func (o rpcOps) FetchBundleFile(dir, path string, refspecs []string) error {
	return o.do("FetchBundleFile", nil, dir, path, refspecs)
}

func (h *Host) DaemonBuild() string {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.daemon
}

func (h *Host) ProcCount() int {
	h.mu.Lock()
	defer h.mu.Unlock()
	return len(h.procs)
}

func SplitRef(ref string) (build, id string) {
	if b, i, ok := strings.Cut(ref, ":"); ok {
		return b, i
	}
	return "", ref
}

func (h *Host) Refresh() {
	if d, ok := h.Base.(interface{ Drop() }); ok {
		d.Drop()
	}
	h.mu.Lock()
	c := h.c
	h.mu.Unlock()
	if c != nil {
		c.rw.Close()
	}
	h.Reconnect()
}

func (h *Host) Inherit(old *Host) {
	old.mu.Lock()
	procs := old.procs
	old.procs = map[string]*cproc{}
	relay := old.relayTo
	old.mu.Unlock()
	h.mu.Lock()
	maps.Copy(h.procs, procs)
	if h.relayTo == 0 {
		h.relayTo = relay
	}
	h.mu.Unlock()
	for id, p := range procs {
		p.mu.Lock()
		p.h = h
		p.attached = false
		ended := p.ended
		p.mu.Unlock()
		if ended {
			h.mu.Lock()
			if h.procs[id] == p {
				delete(h.procs, id)
			}
			h.mu.Unlock()
		}
	}
}

func (h *Host) Suspend() {
	h.mu.Lock()
	h.suspended = true
	c := h.c
	h.mu.Unlock()
	h.setState(host.Unreachable, IdleReason)
	if s, ok := h.Base.(interface{ Suspend() }); ok {
		s.Suspend()
	}
	if c != nil {
		c.rw.Close()
	}
	h.Reconnect()
}

func (h *Host) Resume() {
	h.mu.Lock()
	h.suspended = false
	h.mu.Unlock()
	if s, ok := h.Base.(interface{ Resume() }); ok {
		s.Resume()
	}
	h.Reconnect()
}

func (h *Host) Suspended() bool {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.suspended
}

func (h *Host) SetIdleKill(d time.Duration) {
	h.mu.Lock()
	h.IdleKill = d
	c := h.c
	h.mu.Unlock()
	if c != nil && d > 0 {
		args, _ := json.Marshal(Config{IdleKill: d})
		go c.call(context.Background(), Msg{Op: "config", Args: args}, nil)
	}
}

func relayURL(port int, path string) (string, error) {
	u, err := url.Parse(path)
	if err != nil || u.Scheme != "" || u.Host != "" || u.User != nil || !strings.HasPrefix(u.Path, "/mcp/") || strings.HasPrefix(path, "//") {
		return "", fmt.Errorf("the relay refuses %q", path)
	}
	out := url.URL{Scheme: "http", Host: "127.0.0.1:" + strconv.Itoa(port), Path: u.Path, RawQuery: u.RawQuery}
	return out.String(), nil
}

func (h *Host) Forget(ctx context.Context, proc string) error {
	return h.call(ctx, Msg{Op: "forget", Proc: proc}, nil)
}

func (h *Host) Ping(ctx context.Context) error {
	return h.call(ctx, Msg{Op: "ping"}, nil)
}

var HeartbeatEvery = 15 * time.Second

func heartbeat(c *client, every time.Duration) {
	t := time.NewTicker(every)
	defer t.Stop()
	for {
		select {
		case <-c.done:
			return
		case <-t.C:
			ctx, cancel := context.WithTimeout(context.Background(), every)
			err := c.call(ctx, Msg{Op: "ping"}, nil)
			cancel()
			if err != nil {
				c.rw.Close()
				return
			}
		}
	}
}

func newKey() string {
	b := make([]byte, 12)
	_, _ = rand.Read(b)
	return hex.EncodeToString(b)
}

func (h *Host) endStray(key string) {
	for deadline := time.Now().Add(10 * time.Minute); time.Now().Before(deadline); time.Sleep(2 * time.Second) {
		if h.client() == nil {
			continue
		}
		ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
		procs, err := h.Procs(ctx)
		if err == nil {
			for _, p := range procs {
				if p.Key == key && !p.Exited {
					if ferr := h.Forget(ctx, p.Proc); ferr != nil {
						err = ferr
					}
				}
			}
		}
		cancel()
		if err == nil {
			return
		}
	}
}

func (p *cproc) Reaped() bool {
	<-p.done
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.reaped
}
