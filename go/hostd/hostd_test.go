package hostd

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"io/fs"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"switchboard/host"
	"switchboard/repo"
)

var helperBin = sync.OnceValues(func() (string, error) {
	dir, err := os.MkdirTemp("", "hostd-bin")
	if err != nil {
		return "", err
	}
	bin := filepath.Join(dir, "switchboard-hostd")
	out, err := exec.Command("go", "build", "-o", bin, "../cmd/switchboard-hostd").CombinedOutput()
	if err != nil {
		return "", errors.New(string(out))
	}
	return bin, nil
})

type pipe struct {
	cmd *exec.Cmd
	io.Reader
	io.WriteCloser
}

var blackhole atomic.Bool

func (p *pipe) Write(b []byte) (int, error) {
	if blackhole.Load() {
		return len(b), nil
	}
	return p.WriteCloser.Write(b)
}

func (p *pipe) Close() error {
	p.WriteCloser.Close()
	return p.cmd.Process.Kill()
}

func localHelper(t *testing.T) (*Host, string, func(bool)) {
	bin, err := helperBin()
	if err != nil {
		t.Fatal(err)
	}
	dir, err := os.MkdirTemp("/tmp", testDirPrefix)
	if err != nil {
		t.Fatal(err)
	}
	var mu sync.Mutex
	var last *pipe
	refuse := false
	dial := func(ctx context.Context) (io.ReadWriteCloser, error) {
		mu.Lock()
		no := refuse
		mu.Unlock()
		if no {
			return nil, errors.New("refused")
		}
		cmd := exec.Command(bin, "connect", dir)
		in, _ := cmd.StdinPipe()
		out, _ := cmd.StdoutPipe()
		if err := cmd.Start(); err != nil {
			return nil, err
		}
		p := &pipe{cmd: cmd, Reader: out, WriteCloser: in}
		mu.Lock()
		last = p
		mu.Unlock()
		return p, nil
	}
	data, _ := os.ReadFile(bin)
	h := NewHost("local", &host.Local{}, BuildOf(data), dial)
	h.Begin()
	waitState(t, h, host.Connected)
	drop := func(away bool) {
		mu.Lock()
		refuse = away
		p := last
		mu.Unlock()
		if away {
			p.Close()
		} else {
			h.Reconnect()
		}
	}
	t.Cleanup(func() {
		h.Close()
		if b, err := os.ReadFile(filepath.Join(dir, "daemon.log")); err == nil && len(b) > 0 {
			t.Logf("daemon log: %s", b)
		}
		out, _ := exec.Command("pgrep", "-f", bin+" daemon "+dir).Output()
		for _, f := range strings.Fields(string(out)) {
			if pid, err := strconv.Atoi(f); err == nil {
				if p, err := os.FindProcess(pid); err == nil {
					_ = p.Kill()
				}
			}
		}
		os.RemoveAll(dir)
	})
	return h, dir, drop
}

func waitState(t *testing.T, h *Host, st host.State) {
	t.Helper()
	deadline := time.Now().Add(20 * time.Second)
	for h.State() != st {
		if time.Now().After(deadline) {
			t.Fatalf("state %s, want %s: %s", h.State(), st, h.LastError())
		}
		time.Sleep(10 * time.Millisecond)
	}
}

type lines struct {
	mu  sync.Mutex
	got []string
}

func (l *lines) add(b []byte) {
	l.mu.Lock()
	l.got = append(l.got, string(b))
	l.mu.Unlock()
}

func (l *lines) wait(t *testing.T, n int) []string {
	t.Helper()
	deadline := time.Now().Add(10 * time.Second)
	for {
		l.mu.Lock()
		got := append([]string(nil), l.got...)
		l.mu.Unlock()
		if len(got) >= n {
			return got
		}
		if time.Now().After(deadline) {
			t.Fatalf("got %d lines, want %d: %q", len(got), n, got)
		}
		time.Sleep(10 * time.Millisecond)
	}
}

func TestAProcessKeepsRunningThroughADroppedPipeAndReplaysWhatItMissed(t *testing.T) {
	h, _, drop := localHelper(t)
	var l lines
	p, err := h.Start(host.Spec{Argv: []string{"sh", "-c", `echo first; while read x; do echo "got $x"; done`}}, l.add)
	if err != nil {
		t.Fatal(err)
	}
	l.wait(t, 1)
	drop(true)
	waitState(t, h, host.Unreachable)
	_ = p.Write([]byte("one\n"))
	_ = p.Write([]byte("two\n"))
	drop(false)
	waitState(t, h, host.Connected)
	got := l.wait(t, 3)
	if strings.Join(got, ",") != "first,got one,got two" {
		t.Fatalf("lines %q", got)
	}
	_ = p.CloseInput()
	select {
	case <-p.Done():
	case <-time.After(10 * time.Second):
		t.Fatal("no exit")
	}
	if p.Lost() || p.Err() != nil {
		t.Fatalf("lost %v err %v", p.Lost(), p.Err())
	}
}

func TestOutputPrintedWhileAwayArrivesOnceInOrder(t *testing.T) {
	h, _, drop := localHelper(t)
	var l lines
	p, err := h.Start(host.Spec{Argv: []string{"sh", "-c", `for i in 1 2 3 4 5 6; do echo $i; sleep 0.2; done`}}, l.add)
	if err != nil {
		t.Fatal(err)
	}
	l.wait(t, 1)
	drop(true)
	time.Sleep(700 * time.Millisecond)
	drop(false)
	<-p.Done()
	if got := strings.Join(l.wait(t, 6), ""); got != "123456" {
		t.Fatalf("lines %q", got)
	}
}

func TestANewClientAdoptsAProcessAndReadsItsWholeLog(t *testing.T) {
	h, _, drop := localHelper(t)
	var l lines
	p, err := h.Start(host.Spec{Argv: []string{"sh", "-c", `read x; echo "a $x"; read y; echo "b $y"`}, Key: "session-1"}, l.add)
	if err != nil {
		t.Fatal(err)
	}
	_ = p.Write([]byte("x\n"))
	l.wait(t, 1)
	id := p.(*cproc).ID()
	drop(true)
	h.Detach()
	waitState(t, h, host.Unreachable)
	drop(false)
	waitState(t, h, host.Connected)
	ctx := context.Background()
	procs, err := h.Procs(ctx)
	if err != nil || len(procs) != 1 || !strings.HasPrefix(procs[0].Key, "session-1-") || procs[0].Exited {
		t.Fatalf("procs %+v %v", procs, err)
	}
	log, err := h.Log(ctx, id)
	if err != nil || len(log) != 2 || !log[0].In || string(log[1].Data) != "a x" {
		t.Fatalf("log %+v %v", log, err)
	}
	var again lines
	q, info, err := h.Adopt(ctx, id, 0, nil, again.add)
	if err != nil || !strings.HasPrefix(info.Key, "session-1-") {
		t.Fatal(info, err)
	}
	_ = q.Write([]byte("y\n"))
	if got := strings.Join(again.wait(t, 2), ","); got != "a x,b y" {
		t.Fatalf("adopted lines %q", got)
	}
	<-q.Done()
}

func TestFilesRunAndRepoOperationsGoThroughTheHelper(t *testing.T) {
	h, _, _ := localHelper(t)
	ctx := context.Background()
	dir := t.TempDir()
	if _, err := host.Output(ctx, h, host.Cmd{Argv: []string{"sh", "-c", `git init -q -b main && git config user.email t@t && git config user.name t && echo a > a.txt && git add . && git commit -qm init`}, Dir: dir}); err != nil {
		t.Fatal(err)
	}
	ops := repo.For(h)
	if _, ok := ops.(rpcOps); !ok {
		t.Fatalf("ops %T", ops)
	}
	root := ops.Root(dir)
	if real, _ := filepath.EvalSymlinks(dir); root != real {
		t.Fatalf("root %q", root)
	}
	sha, err := ops.Checkpoint(dir, repo.CheckpointRef("s", 0))
	if err != nil || sha == "" {
		t.Fatal(sha, err)
	}
	if err := os.WriteFile(filepath.Join(dir, "a.txt"), []byte("b\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	patch, err := ops.Changes(dir, []string{sha}, 1<<20)
	if err != nil || !strings.Contains(string(patch.Text), "+b") {
		t.Fatalf("patch %+v %v", patch, err)
	}
	if out, err := ops.Git(dir, nil, "rev-parse", "--abbrev-ref", "HEAD"); err != nil || out != "main" {
		t.Fatal(out, err)
	}
	if _, err := ops.Git(dir, nil, "no-such-command"); err == nil {
		t.Fatal("bad git command did not fail")
	}
	if err := ops.Restore(dir, sha); err != nil {
		t.Fatal(err)
	}
	if b, _ := os.ReadFile(filepath.Join(dir, "a.txt")); string(b) != "a\n" {
		t.Fatalf("restore left %q", b)
	}
	if _, err := h.ReadFile(ctx, filepath.Join(dir, "missing"), 0); !errors.Is(err, fs.ErrNotExist) {
		t.Fatalf("missing: %v", err)
	}
	if l, err := h.Load(ctx); err != nil || l.Cores == 0 {
		t.Fatal(l, err)
	}
}

func TestToolCallsRelayToThisMacAndFailSoftWhenItIsAway(t *testing.T) {
	RelayHold = time.Second
	h, _, drop := localHelper(t)
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer ln.Close()
	go http.Serve(ln, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		b, _ := io.ReadAll(r.Body)
		w.Header().Set("Content-Type", "application/json")
		w.Write([]byte(`{"path":"` + r.URL.Path + `","body":` + string(b) + `}`))
	}))
	port, err := h.Relay(context.Background(), ln.Addr().(*net.TCPAddr).Port)
	if err != nil {
		t.Fatal(err)
	}
	url := "http://127.0.0.1:" + strconv.Itoa(port) + "/mcp/tok"
	resp, err := http.Post(url, "application/json", strings.NewReader(`{"id":7}`))
	if err != nil {
		t.Fatal(err)
	}
	b, _ := io.ReadAll(resp.Body)
	if string(b) != `{"path":"/mcp/tok","body":{"id":7}}` {
		t.Fatalf("relayed %s", b)
	}
	drop(true)
	waitState(t, h, host.Unreachable)
	resp, err = http.Post(url, "application/json", strings.NewReader(`{"jsonrpc":"2.0","id":8}`))
	if err != nil {
		t.Fatal(err)
	}
	b, _ = io.ReadAll(resp.Body)
	if !strings.Contains(string(b), `"isError":true`) || !strings.Contains(string(b), `"id":8`) {
		t.Fatalf("away answer %s", b)
	}
}

func TestARefreshReconnectsAndTheProcessCarriesOn(t *testing.T) {
	h, _, _ := localHelper(t)
	var l lines
	p, err := h.Start(host.Spec{Argv: []string{"sh", "-c", `while read x; do echo "got $x"; done`}}, l.add)
	if err != nil {
		t.Fatal(err)
	}
	h.Refresh()
	waitState(t, h, host.Connected)
	_ = p.Write([]byte("after\n"))
	if got := l.wait(t, 1); got[0] != "got after" {
		t.Fatalf("lines %q", got)
	}
	_ = p.CloseInput()
	<-p.Done()
}

func TestAHostsQuietLimitEndsAnAgentThatPrintsNothingWhileNoClientIsThere(t *testing.T) {
	dir := t.TempDir()
	_ = os.MkdirAll(filepath.Join(dir, "logs"), 0o700)
	s := NewServer(dir, "test")
	sp, err := s.start(nil, host.Spec{Argv: []string{"sleep", "60"}})
	if err != nil {
		t.Fatal(err)
	}
	p := s.proc(sp.Proc)
	s.handle(&sconn{s: s, w: bufio.NewWriter(io.Discard)}, Msg{Op: "config", Args: []byte(`{"idleKill":50000000}`)})
	time.Sleep(100 * time.Millisecond)
	s.mu.Lock()
	s.lastSeen = time.Now().Add(-time.Second)
	s.mu.Unlock()
	if s.reapOnce() {
		t.Fatal("the daemon wants to exit with an agent running")
	}
	select {
	case <-p.p.Done():
	case <-time.After(5 * time.Second):
		t.Fatal("the quiet agent was not ended")
	}
}

func TestALineHandlerMayWaitForStartToReturn(t *testing.T) {
	h, _, _ := localHelper(t)
	started := make(chan struct{})
	got := make(chan string, 4)
	p, err := h.Start(host.Spec{Argv: []string{"sh", "-c", `echo hello; read x; echo "got $x"`}}, func(b []byte) {
		select {
		case <-started:
		case <-time.After(5 * time.Second):
			got <- "timed out"
			return
		}
		got <- string(b)
	})
	if err != nil {
		t.Fatal(err)
	}
	close(started)
	if first := <-got; first != "hello" {
		t.Fatalf("first line %q", first)
	}
	_ = p.Write([]byte("x\n"))
	if second := <-got; second != "got x" {
		t.Fatalf("second line %q", second)
	}
	<-p.Done()
}

func TestAnAdoptedProcessIsHandedOverBeforeItsLinesArrive(t *testing.T) {
	h, _, drop := localHelper(t)
	p, err := h.Start(host.Spec{Argv: []string{"sh", "-c", `echo one; read x; echo "got $x"`}}, func([]byte) {})
	if err != nil {
		t.Fatal(err)
	}
	time.Sleep(200 * time.Millisecond)
	id := p.(*cproc).ID()
	drop(true)
	h.Detach()
	waitState(t, h, host.Unreachable)
	drop(false)
	waitState(t, h, host.Connected)
	got := make(chan string, 4)
	var mine host.Proc
	_, _, err = h.Adopt(context.Background(), id, 0, func(q host.Proc) { mine = q }, func(b []byte) {
		if string(b) == "one" {
			_ = mine.Write([]byte("x\n"))
		}
		got <- string(b)
	})
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"one", "got x"} {
		select {
		case g := <-got:
			if g != want {
				t.Fatalf("line %q, want %q", g, want)
			}
		case <-time.After(10 * time.Second):
			t.Fatalf("no %q", want)
		}
	}
}

func TestARelayedCallCanOnlyReachTheToolServer(t *testing.T) {
	for _, path := range []string{"@example.com/x", "//example.com/x", "/other", "", "http://example.com/mcp/x"} {
		if u, err := relayURL(1234, path); err == nil {
			t.Errorf("%q became %q", path, u)
		}
	}
	u, err := relayURL(1234, "/mcp/abc?x=1")
	if err != nil || u != "http://127.0.0.1:1234/mcp/abc?x=1" {
		t.Fatalf("%q %v", u, err)
	}
}

func TestAWriteLostOnADyingLinkIsSentAgainAfterTheReconnect(t *testing.T) {
	h, _, drop := localHelper(t)
	var l lines
	p, err := h.Start(host.Spec{Argv: []string{"sh", "-c", `while read x; do echo "got $x"; done`}}, l.add)
	if err != nil {
		t.Fatal(err)
	}
	_ = p.Write([]byte("one\n"))
	l.wait(t, 1)
	blackhole.Store(true)
	_ = p.Write([]byte("two\n"))
	time.Sleep(200 * time.Millisecond)
	drop(true)
	blackhole.Store(false)
	waitState(t, h, host.Unreachable)
	drop(false)
	waitState(t, h, host.Connected)
	if got := strings.Join(l.wait(t, 2), ","); got != "got one,got two" {
		t.Fatalf("lines %q", got)
	}
	_ = p.Write([]byte("three\n"))
	if got := strings.Join(l.wait(t, 3), ","); got != "got one,got two,got three" {
		t.Fatalf("lines %q", got)
	}
	_ = p.CloseInput()
	<-p.Done()
}

func TestALinkThatStopsAnsweringIsNoticedByTheHeartbeat(t *testing.T) {
	old := HeartbeatEvery
	HeartbeatEvery = 200 * time.Millisecond
	t.Cleanup(func() { HeartbeatEvery = old })
	h, _, _ := localHelper(t)
	var states []host.State
	var mu sync.Mutex
	h.OnState(func(st host.State) {
		mu.Lock()
		states = append(states, st)
		mu.Unlock()
	})
	blackhole.Store(true)
	time.Sleep(1500 * time.Millisecond)
	blackhole.Store(false)
	waitState(t, h, host.Connected)
	mu.Lock()
	defer mu.Unlock()
	if !slices.Contains(states, host.Unreachable) {
		t.Fatalf("states %v: the silent link was never dropped", states)
	}
}

type brokenAfter struct {
	n      int
	closed chan struct{}
}

func (b *brokenAfter) Read([]byte) (int, error) { <-b.closed; return 0, io.EOF }
func (b *brokenAfter) Write(p []byte) (int, error) {
	if b.n == 0 {
		return 0, errors.New("broken pipe")
	}
	b.n--
	return len(p), nil
}
func (b *brokenAfter) Close() error { return nil }

func TestWritesQueuedWhileAwayAreKeptWhenTheLinkBreaksDuringTheResend(t *testing.T) {
	link := &brokenAfter{n: 1, closed: make(chan struct{})}
	defer close(link.closed)
	c := newClient(link, func(Msg) {})
	p := &cproc{id: "p1", done: make(chan struct{})}
	for _, w := range []string{"W1", "W2", "W3"} {
		p.queue = append(p.queue, Msg{Op: "write", Proc: "p1", Data: []byte(w)})
	}
	p.resume(c, ProcInfo{})
	var left []string
	for _, m := range append(append([]Msg{}, p.sent...), p.queue...) {
		left = append(left, string(m.Data))
	}
	if strings.Join(left, ",") != "W1,W2,W3" {
		t.Fatalf("kept for the next reattach: %v", left)
	}
}

type slowReader struct{ net.Conn }

func (s slowReader) Read(p []byte) (int, error) {
	time.Sleep(20 * time.Millisecond)
	return s.Conn.Read(p[:min(len(p), 64<<10)])
}

func TestASmallReplyIsNotHeldBehindALargeOne(t *testing.T) {
	a, b := net.Pipe()
	defer a.Close()
	defer b.Close()
	sc := &sconn{w: bufio.NewWriter(a), c: a}
	c := newClient(slowReader{b}, func(Msg) {})
	big, small := make(chan Msg, 1), make(chan Msg, 1)
	c.mu.Lock()
	c.wait[1], c.wait[2] = big, small
	c.mu.Unlock()
	payload := `"` + strings.Repeat("x", 4<<20) + `"`
	go sc.send(Msg{ID: 1, Res: json.RawMessage(payload)})
	time.Sleep(100 * time.Millisecond)
	go sc.send(Msg{ID: 2, Res: json.RawMessage(`"pong"`)})
	select {
	case <-small:
	case m := <-big:
		t.Fatalf("the large reply (%d bytes) came first", len(m.Res))
	case <-time.After(10 * time.Second):
		t.Fatal("the small reply waited for the large one")
	}
	select {
	case m := <-big:
		if string(m.Res) != payload {
			t.Fatalf("the large reply arrived as %d bytes", len(m.Res))
		}
	case <-time.After(30 * time.Second):
		t.Fatal("the large reply never arrived")
	}
}

func TestASlowToolCallOnAConnectedMacGetsItsAnswer(t *testing.T) {
	old := RelayHold
	RelayHold = 500 * time.Millisecond
	t.Cleanup(func() { RelayHold = old })
	dir, err := os.MkdirTemp("/tmp", testDirPrefix)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { os.RemoveAll(dir) })
	go NewServer(dir, "").Serve()
	h := NewHost("inproc", &host.Local{}, "", func(ctx context.Context) (io.ReadWriteCloser, error) {
		return net.Dial("unix", SocketPath(dir))
	})
	h.Begin()
	t.Cleanup(h.Close)
	waitState(t, h, host.Connected)
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer ln.Close()
	go http.Serve(ln, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		time.Sleep(3 * time.Second)
		w.Header().Set("Content-Type", "application/json")
		w.Write([]byte(`{"jsonrpc":"2.0","id":9,"result":"done"}`))
	}))
	port, err := h.Relay(context.Background(), ln.Addr().(*net.TCPAddr).Port)
	if err != nil {
		t.Fatal(err)
	}
	resp, err := http.Post("http://127.0.0.1:"+strconv.Itoa(port)+"/mcp/tok", "application/json", strings.NewReader(`{"jsonrpc":"2.0","id":9}`))
	if err != nil {
		t.Fatal(err)
	}
	b, _ := io.ReadAll(resp.Body)
	if !strings.Contains(string(b), `"result":"done"`) {
		t.Fatalf("a slow answer from a connected Mac became %s", b)
	}
}

func TestAStartWhoseAnswerWasLostEndsTheProcessItMade(t *testing.T) {
	h, _, _ := localHelper(t)
	ctx := context.Background()
	var res StartRes
	args, _ := json.Marshal(StartArgs{Spec: host.Spec{Key: "lost-1", Argv: []string{"sleep", "60"}}})
	if err := h.call(ctx, Msg{Op: "start", Args: args}, &res); err != nil {
		t.Fatal(err)
	}
	h.endStray("lost-1")
	procs, err := h.Procs(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if slices.ContainsFunc(procs, func(p ProcInfo) bool { return p.Key == "lost-1" && !p.Exited }) {
		t.Fatal("the process of a lost start still runs")
	}
}

func TestEveryStartHasItsOwnKey(t *testing.T) {
	h, _, _ := localHelper(t)
	for range 2 {
		p, err := h.Start(host.Spec{Key: "session-1", Argv: []string{"sleep", "30"}}, func([]byte) {})
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(p.Kill)
	}
	procs, err := h.Procs(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	seen := map[string]bool{}
	for _, p := range procs {
		if seen[p.Key] {
			t.Fatalf("two processes share the key %q, so ending a lost start could end the other", p.Key)
		}
		seen[p.Key] = true
	}
}

type slowConn struct {
	net.Conn
	bps int
}

func (s slowConn) Write(b []byte) (int, error) {
	n := 0
	for len(b) > 0 {
		k := min(len(b), 4096)
		m, err := s.Conn.Write(b[:k])
		n += m
		if err != nil {
			return n, err
		}
		b = b[k:]
		time.Sleep(time.Duration(float64(k) / float64(s.bps) * float64(time.Second)))
	}
	return n, nil
}

func TestALargeUploadOnASlowLinkKeepsTheLink(t *testing.T) {
	dir, _ := os.MkdirTemp("/tmp", testDirPrefix)
	defer os.RemoveAll(dir)
	go NewServer(dir, "").Serve()
	time.Sleep(300 * time.Millisecond)
	old := HeartbeatEvery
	HeartbeatEvery = 1 * time.Second
	defer func() { HeartbeatEvery = old }()
	dial := func(ctx context.Context) (io.ReadWriteCloser, error) {
		c, err := net.Dial("unix", SocketPath(dir))
		if err != nil {
			return nil, err
		}
		return slowConn{c, 1 << 20}, nil
	}
	h := NewHost("zz", &host.Local{}, "", dial)
	h.Begin()
	for h.State() != host.Connected {
		time.Sleep(50 * time.Millisecond)
	}
	f := filepath.Join(dir, "up")
	err := h.Append(context.Background(), f, make([]byte, 2400<<10))
	if err != nil {
		t.Fatalf("a large upload on a slow link: %v, state now %v", err, h.State())
	}
	if b, _ := os.ReadFile(f); len(b) != 2400<<10 {
		t.Fatalf("%d bytes arrived", len(b))
	}
}

func TestAReconnectNeverHoldsTheHostWhileWaitingOnAProcess(t *testing.T) {
	h, _, _ := localHelper(t)
	p, err := h.Start(host.Spec{Argv: []string{"sh", "-c", `while read x; do :; done`}}, func([]byte) {})
	if err != nil {
		t.Fatal(err)
	}
	cp := p.(*cproc)
	cp.mu.Lock()
	locked := true
	t.Cleanup(func() {
		if locked {
			cp.mu.Unlock()
		}
	})
	h.Refresh()
	for deadline := time.Now().Add(5 * time.Second); h.State() == host.Connected && time.Now().Before(deadline); time.Sleep(5 * time.Millisecond) {
	}
	time.Sleep(time.Second)
	got := make(chan struct{})
	go func() { h.client(); close(got) }()
	select {
	case <-got:
	case <-time.After(5 * time.Second):
		t.Fatal("the reconnect holds the host while it waits on a process's lock")
	}
	cp.mu.Unlock()
	locked = false
	waitState(t, h, host.Connected)
}

type silentLink struct {
	closed chan struct{}
	once   sync.Once
}

func (l *silentLink) Read([]byte) (int, error)    { <-l.closed; return 0, io.EOF }
func (l *silentLink) Write(p []byte) (int, error) { return len(p), nil }
func (l *silentLink) Close() error                { l.once.Do(func() { close(l.closed) }); return nil }

func TestAReattachThatFailsClosesTheConnectionToTryAgain(t *testing.T) {
	link := &silentLink{closed: make(chan struct{})}
	c := newClient(link, func(Msg) {})
	h := NewHost("half", &host.Local{}, "", nil)
	p := &cproc{h: h, id: "p1", done: make(chan struct{})}
	ctx, cancel := context.WithTimeout(context.Background(), 200*time.Millisecond)
	defer cancel()
	if err := p.reattach(ctx, c); err == nil {
		t.Fatal("an attach with no answer reported success")
	}
	select {
	case <-link.closed:
	case <-time.After(2 * time.Second):
		t.Fatal("the connection stayed open with the process half attached")
	}
}

func TestAProcessTheDaemonCannotReattachIsLostNotRetriedForever(t *testing.T) {
	a, b := net.Pipe()
	defer a.Close()
	defer b.Close()
	c := newClient(a, func(Msg) {})
	go func() {
		sc := bufio.NewScanner(b)
		for sc.Scan() {
			var m Msg
			_ = json.Unmarshal(sc.Bytes(), &m)
			out, _ := json.Marshal(Msg{ID: m.ID, Err: "open log: permission denied"})
			_, _ = b.Write(append(out, '\n'))
		}
	}()
	h := NewHost("half", &host.Local{}, "", nil)
	p := &cproc{h: h, id: "p1", done: make(chan struct{})}
	if err := p.reattach(context.Background(), c); err != nil {
		t.Fatalf("a daemon error dropped the connection: %v", err)
	}
	select {
	case <-p.done:
	default:
		t.Fatal("the process was left half attached")
	}
}

type crawlReader struct{ net.Conn }

func (s crawlReader) Read(p []byte) (int, error) {
	time.Sleep(100 * time.Millisecond)
	return s.Conn.Read(p[:min(len(p), 16<<10)])
}

func TestALargeOutputLineOnASlowLinkArrives(t *testing.T) {
	a, b := net.Pipe()
	defer a.Close()
	defer b.Close()
	sc := &sconn{w: bufio.NewWriter(a), c: a, timeout: 3 * time.Second}
	got := make(chan Msg, 1)
	newClient(crawlReader{b}, func(m Msg) { got <- m })
	line := bytes.Repeat([]byte("x"), 1<<20)
	if err := sc.send(Msg{Ev: "line", Proc: "p1", Seq: 7, Data: line}); err != nil {
		t.Fatalf("the line could not be sent: %v", err)
	}
	select {
	case m := <-got:
		if m.Ev != "line" || m.Seq != 7 || !bytes.Equal(m.Data, line) {
			t.Fatalf("got %s seq %d, %d bytes", m.Ev, m.Seq, len(m.Data))
		}
	case <-time.After(30 * time.Second):
		t.Fatal("the line never arrived")
	}
}
