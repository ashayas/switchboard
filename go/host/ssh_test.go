package host

import (
	"bytes"
	"context"
	"encoding/base64"
	"errors"
	"io/fs"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"
)

func TestQuoteSurvivesShellsAndLeadingDashes(t *testing.T) {
	for _, s := range []string{"plain", "with space", "it's", "-n", "a\nb", `$HOME`, "`x`", "", `back\slash`, "ü"} {
		out, err := exec.Command("sh", "-c", "printf %s "+Quote(s)).Output()
		if err != nil || string(out) != s {
			t.Errorf("Quote(%q) gave %q, %v", s, out, err)
		}
	}
}

func TestWrappedScriptsRunUnchangedUnderShAndZsh(t *testing.T) {
	script := `printf '%s|%s' "it's" "$((1+2))"`
	for _, sh := range []string{"sh", "zsh", "bash"} {
		if _, err := exec.LookPath(sh); err != nil {
			continue
		}
		out, err := exec.Command(sh, "-c", Wrap(script)).Output()
		if err != nil || string(out) != "it's|3" {
			t.Errorf("%s: got %q, %v", sh, out, err)
		}
	}
}

func TestProbeReadsTheLoginPathPastBannerNoise(t *testing.T) {
	out := "Welcome!\n" + infoMark + "\nLinux\naarch64\n/home/u\n/tmp/\n8\n/bin/bash\n\nmotd " + pathMark + "/usr/bin:/home/u/.local/bin" + pathMark + "\n"
	info, err := parseProbe(out)
	if err != nil {
		t.Fatal(err)
	}
	want := Info{OS: "linux", Arch: "arm64", Home: "/home/u", Temp: "/tmp", Data: "/home/u/.local/share", Cores: 8, Shell: "/bin/bash", Path: "/usr/bin:/home/u/.local/bin"}
	if info.Env != nil {
		t.Fatalf("an environment from nowhere: %q", info.Env)
	}
	info.Env = nil
	if !reflect.DeepEqual(info, want) {
		t.Fatalf("got %+v, want %+v", info, want)
	}
}

func TestProbeReadsTheLoginEnvironment(t *testing.T) {
	env := "HOME=/home/u\nANTHROPIC_API_KEY=k1\nMULTI=a\nb\nPWD=/x\nSHLVL=2\nSSH_CONNECTION=1 2 3 4\n_=/usr/bin/env\n"
	out := infoMark + "\nLinux\nx86_64\n/home/u\n/tmp\n4\n/bin/bash\n\n" + pathMark + "/usr/bin" + pathMark + "\n" +
		envMark + base64.StdEncoding.EncodeToString([]byte(strings.ReplaceAll(env, `\n`, "\n"))) + envMark + "\n"
	info, err := parseProbe(out)
	if err != nil {
		t.Fatal(err)
	}
	want := []string{"HOME=/home/u", "ANTHROPIC_API_KEY=k1", "MULTI=a\nb"}
	if !reflect.DeepEqual(info.Env, want) {
		t.Fatalf("login environment %q, want %q", info.Env, want)
	}
}

func TestAStartLineTakesTheLoginEnvironmentFromItsFile(t *testing.T) {
	file := filepath.Join(t.TempDir(), "login.env")
	if err := os.WriteFile(file, []byte(EnvFile([]string{"FOO=from login", "BAR=it's", "MULTI=a\nb", "1BAD=x"})), 0o600); err != nil {
		t.Fatal(err)
	}
	line := execLine("", []string{"BAR=from account"}, "", false, []string{"sh", "-c", `printf '%s|%s|%s' "$FOO" "$BAR" "$MULTI"`}, file)
	out, err := exec.Command("/bin/sh", "-c", line).Output()
	if err != nil || string(out) != "from login|from account|a\nb" {
		t.Fatalf("got %q %v", out, err)
	}
	if out, err := exec.Command("/bin/sh", "-c", execLine("", nil, "", false, []string{"true"}, file+".missing")).CombinedOutput(); err != nil {
		t.Fatalf("a missing file stopped the start: %q %v", out, err)
	}
}

func TestStatParsesGnuAndBsdOutput(t *testing.T) {
	for _, out := range []string{"directory|4096|1700000000\n", "Directory|64|1700000000\n"} {
		fi, err := parseStat(out)
		if err != nil || !fi.Dir || fi.Mod.Unix() != 1700000000 {
			t.Errorf("%q: %+v %v", out, fi, err)
		}
	}
	fi, _ := parseStat("regular file|12|1700000000")
	if fi.Dir || fi.Size != 12 {
		t.Errorf("file: %+v", fi)
	}
}

func TestLoadParsesLinuxAndMacOutput(t *testing.T) {
	l := ParseLoad("4\n__proc__\n1.50 1.00 0.50 1/100 1\n__mem__\nMemTotal: 1000 kB\nMemAvailable: 250 kB\nSwapTotal: 0 kB\n")
	if l.Cores != 4 || l.Load1 != 1.5 || l.MemFree != 25 {
		t.Errorf("linux: %+v", l)
	}
	m := ParseLoad("8\n__sysctl__\n{ 2.00 1.00 1.00 }\n__lvl__\n40\n__pr__\n1\n__sw__\ntotal = 1024.00M  used = 10.00M  free = 1014.00M\n")
	if m.Cores != 8 || m.Load1 != 2 || m.MemFree != 40 || m.Pressure != 1 || m.Swap != "10.00M" {
		t.Errorf("mac: %+v", m)
	}
}

func testSSH(t *testing.T) *SSH {
	spec := os.Getenv("SWITCHBOARD_TEST_SSH")
	if spec == "" {
		t.Skip("SWITCHBOARD_TEST_SSH is not set")
	}
	f := strings.Fields(spec)
	s := NewSSH("test", f[len(f)-1], f[:len(f)-1])
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	if err := s.Connect(ctx); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(s.Close)
	return s
}

func TestSSHHostRunsCommandsAndFiles(t *testing.T) {
	s := testSSH(t)
	ctx := context.Background()
	info, err := s.Info(ctx)
	if err != nil || info.Home == "" || info.Path == "" {
		t.Fatalf("info %+v %v", info, err)
	}
	r, err := s.Run(ctx, Cmd{Argv: []string{"sh", "-c", `printf '%s|%s' "$1" "$FOO"; cat; exit 3`, "x", "it's -n"}, Env: []string{"FOO=a b"}, Stdin: []byte("in")})
	if err != nil || r.Code != 3 || string(r.Out) != "it's -n|a bin" {
		t.Fatalf("run %q %d %v", r.Out, r.Code, err)
	}
	tmp, err := s.TempFile(ctx, "sbtest-")
	if err != nil {
		t.Fatal(err)
	}
	defer s.Remove(ctx, tmp)
	if err := s.WriteFile(ctx, tmp, []byte("hello\x00world"), 0o600); err != nil {
		t.Fatal(err)
	}
	b, err := s.ReadFile(ctx, tmp, 5)
	if err != nil || string(b) != "hello" {
		t.Fatalf("read %q %v", b, err)
	}
	fi, err := s.Stat(ctx, tmp)
	if err != nil || fi.Size != 11 || fi.Dir {
		t.Fatalf("stat %+v %v", fi, err)
	}
	if _, err := s.ReadFile(ctx, tmp+"-missing", 0); !errors.Is(err, fs.ErrNotExist) {
		t.Fatalf("missing file: %v", err)
	}
	if err := s.CopyFile(ctx, tmp, tmp+"-copy"); err != nil {
		t.Fatal(err)
	}
	defer s.Remove(ctx, tmp+"-copy")
	fc, _ := s.Stat(ctx, tmp+"-copy")
	if !fc.Mod.Equal(fi.Mod) {
		t.Errorf("copy lost its time: %v vs %v", fc.Mod, fi.Mod)
	}
	if l, err := s.Load(ctx); err != nil || l.Cores < 1 {
		t.Errorf("load %+v %v", l, err)
	}
}

func TestSSHProcessStreamsLinesAndEndsOnClose(t *testing.T) {
	s := testSSH(t)
	var mu sync.Mutex
	var got []string
	p, err := s.Start(Spec{Argv: []string{"sh", "-c", `while read l; do echo "got $l"; done; echo bye`}, Low: true}, func(b []byte) {
		mu.Lock()
		got = append(got, string(b))
		mu.Unlock()
	})
	if err != nil {
		t.Fatal(err)
	}
	if p.Pid() <= 0 {
		t.Fatal("no remote pid")
	}
	u, err := s.Usage(context.Background(), []int{p.Pid()})
	if err != nil || u[p.Pid()].RSS == 0 {
		t.Errorf("usage %+v %v", u, err)
	}
	_ = p.Write([]byte("one\n"))
	_ = p.CloseInput()
	select {
	case <-p.Done():
	case <-time.After(10 * time.Second):
		t.Fatal("process did not end")
	}
	if strings.Join(got, ",") != "got one,bye" || p.Lost() {
		t.Fatalf("got %v lost=%v err=%v", got, p.Lost(), p.Err())
	}
}

func TestSSHKillEndsDetachedChildren(t *testing.T) {
	s := testSSH(t)
	p, err := s.Start(Spec{Argv: []string{"sh", "-c", `sleep 777 & cat`}}, func([]byte) {})
	if err != nil {
		t.Fatal(err)
	}
	time.Sleep(300 * time.Millisecond)
	p.Kill()
	<-p.Done()
	r, _ := s.Run(context.Background(), Cmd{Argv: []string{"sh", "-c", "ps -A -o args= | grep -c '^sleep 777$' || true"}})
	if string(bytes.TrimSpace(r.Out)) != "0" {
		t.Fatalf("child survived: %s", r.Out)
	}
}

func TestSSHRelayReachesThisMac(t *testing.T) {
	s := testSSH(t)
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer ln.Close()
	go http.Serve(ln, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { w.Write([]byte("mac:" + r.URL.Path)) }))
	port, err := s.Relay(context.Background(), ln.Addr().(*net.TCPAddr).Port)
	if err != nil {
		t.Fatal(err)
	}
	r, err := s.Run(context.Background(), Cmd{Argv: []string{"curl", "-s", "http://127.0.0.1:" + strconv.Itoa(port) + "/secret"}})
	if err != nil || string(r.Out) != "mac:/secret" {
		t.Fatalf("relay %q %v", r.Out, err)
	}
}

func TestAnSSHHostWithoutConnectionSharingRunsAndNoticesADrop(t *testing.T) {
	DirectDefault = true
	t.Cleanup(func() { DirectDefault = runtime.GOOS == "windows" })
	s := testSSH(t)
	r, err := s.Run(context.Background(), Cmd{Argv: []string{"sh", "-c", "echo direct"}})
	if err != nil || string(r.Out) != "direct\n" {
		t.Fatalf("run %q %v", r.Out, err)
	}
	if _, err := s.Relay(context.Background(), 1); err == nil {
		t.Fatal("a direct host claimed a forwarded port")
	}
	changed := make(chan State, 4)
	s.OnState(func(st State) { changed <- st })
	s.Begin()
	s.Drop()
	select {
	case st := <-changed:
		if st == Connected {
			t.Fatalf("state %s after the drop", st)
		}
	case <-time.After(10 * time.Second):
		t.Fatal("the drop went unnoticed")
	}
}

func TestAWholeFileReadOverSSHIsNotCutShort(t *testing.T) {
	s := testSSH(t)
	ctx := context.Background()
	tmp, err := s.TempFile(ctx, "sbbig-")
	if err != nil {
		t.Fatal(err)
	}
	defer s.Remove(ctx, tmp)
	if _, err := Output(ctx, s, Cmd{Argv: []string{"sh", "-c", `head -c 73400320 /dev/zero > "$1"`, "sh", tmp}}); err != nil {
		t.Fatal(err)
	}
	b, err := s.ReadFile(ctx, tmp, 0)
	if err != nil || len(b) != 73400320 {
		t.Fatalf("read %d bytes, %v", len(b), err)
	}
}

func TestAProcessEndedByAnIdleCloseIsLost(t *testing.T) {
	var pids []string
	t.Cleanup(func() {
		if len(pids) > 0 {
			_, _ = Output(context.Background(), testSSH(t), Cmd{Argv: append([]string{"kill", "-KILL"}, pids...)})
		}
	})
	for i := 0; i < 5; i++ {
		s := testSSH(t)
		s.Begin()
		for s.State() != Connected {
			time.Sleep(10 * time.Millisecond)
		}
		p, err := s.Start(Spec{Argv: []string{"sh", "-c", "trap 'exit 3' HUP TERM; while :; do sleep 0.05; done"}}, func([]byte) {})
		if err != nil {
			t.Fatal(err)
		}
		time.Sleep(300 * time.Millisecond)
		pids = append(pids, strconv.Itoa(p.Pid()))
		s.Suspend()
		select {
		case <-p.Done():
		case <-time.After(30 * time.Second):
			t.Fatal("the process outlived the idle close")
		}
		if !p.(interface{ Lost() bool }).Lost() {
			t.Fatalf("try %d: not lost after an idle close: %v", i, p.Err())
		}
		s.Close()
	}
}

func TestThePidIsFoundAfterWarningsFromShellStartup(t *testing.T) {
	p := &sshProc{stderr: &Tail{Max: 4096}, pidSet: make(chan struct{})}
	p.readStderr(strings.NewReader("zshenv: no such file\n" + pidMark + "4242\nreal error\n"))
	<-p.pidSet
	if p.pid != 4242 {
		t.Fatalf("pid %d", p.pid)
	}
	if got := p.stderr.String(); strings.Contains(got, pidMark) || !strings.Contains(got, "zshenv") || !strings.Contains(got, "real error") {
		t.Fatalf("stderr %q", got)
	}
}

func TestAWrappedScriptRunsWhereBase64DecodesOnlyWithCapitalD(t *testing.T) {
	bin := t.TempDir()
	real, err := exec.LookPath("base64")
	if err != nil {
		t.Skip("no base64 here")
	}
	fake := "#!/bin/sh\nif [ \"$1\" = -D ]; then exec '" + real + "' -D; fi\necho garbage\n"
	if err := os.WriteFile(filepath.Join(bin, "base64"), []byte(fake), 0o755); err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command("/bin/sh", "-c", Wrap(`echo "it's fine"`))
	cmd.Env = append(os.Environ(), "PATH="+bin+":/usr/bin:/bin")
	out, err := cmd.Output()
	if err != nil || strings.TrimSpace(string(out)) != "it's fine" {
		t.Fatalf("got %q %v", out, err)
	}
}

func TestAHostReconnectsAfterItsMasterWasKilledHard(t *testing.T) {
	s := testSSH(t)
	s.Begin()
	waitFor := func(st State) {
		t.Helper()
		for deadline := time.Now().Add(45 * time.Second); s.State() != st; time.Sleep(50 * time.Millisecond) {
			if time.Now().After(deadline) {
				t.Fatalf("state %v, want %v (%s)", s.State(), st, s.LastError())
			}
		}
	}
	waitFor(Connected)
	s.mu.Lock()
	m := s.master
	s.mu.Unlock()
	_ = m.Kill()
	for deadline := time.Now().Add(10 * time.Second); s.State() == Connected && time.Now().Before(deadline); time.Sleep(20 * time.Millisecond) {
	}
	waitFor(Connected)
	if _, err := Output(context.Background(), s, Cmd{Argv: []string{"true"}}); err != nil {
		t.Fatalf("after a reconnect: %v", err)
	}
}

func TestProbeTakesTheLoginPathFromTheLoginEnvironment(t *testing.T) {
	env := "PATH=/usr/bin:/home/u/.local/bin\nHOME=/home/u\n"
	out := infoMark + "\nLinux\nx86_64\n/home/u\n/tmp\n4\n/bin/bash\n\n" + envMark + base64.StdEncoding.EncodeToString([]byte(env)) + envMark + "\n"
	info, err := parseProbe(out)
	if err != nil {
		t.Fatal(err)
	}
	if info.Path != "/usr/bin:/home/u/.local/bin" {
		t.Fatalf("login PATH %q", info.Path)
	}
}

func TestAMasterLeftByASwitchboardThatIsGoneIsEnded(t *testing.T) {
	spec := os.Getenv("SWITCHBOARD_TEST_SSH")
	if spec == "" {
		t.Skip("SWITCHBOARD_TEST_SSH is not set")
	}
	f := strings.Fields(spec)
	s := NewSSH("orphan", f[len(f)-1], f[:len(f)-1])
	s.ctlTag = "999999-orphan"
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	if err := s.Connect(ctx); err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	done := s.masterDone
	s.mu.Unlock()
	mine := NewSSH("mine", f[len(f)-1], f[:len(f)-1])
	if err := mine.Connect(ctx); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(mine.Close)
	EndOrphanMasters()
	select {
	case <-done:
	case <-time.After(10 * time.Second):
		s.Close()
		t.Fatal("the orphaned master still runs")
	}
	if _, err := Output(ctx, mine, Cmd{Argv: []string{"true"}}); err != nil {
		t.Fatalf("this Switchboard's own master was ended: %v", err)
	}
}

func TestALoginEnvironmentWithExportedFunctionsKeepsItsVariablesIntact(t *testing.T) {
	out := "PATH=/usr/bin:/bin\nHOME=/home/u\nBASH_FUNC_which%%=() {  echo hi\n}\nBASH_FUNC_module%%=() {  eval x\n}\nEDITOR=vi\n_=/usr/bin/env\n"
	got := LoginEnv(out)
	want := []string{"PATH=/usr/bin:/bin", "HOME=/home/u", "EDITOR=vi"}
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("login environment %q, want %q", got, want)
	}
}

func TestACommandForTheUserToTypeWorksUnderAnyLoginShell(t *testing.T) {
	script := `cd /tmp && test -n "${SHELL:-sh}" && K=` + Quote("/tmp/my dir") + ` printenv K`
	for _, sh := range []string{"sh", "bash", "zsh", "csh", "tcsh", "fish"} {
		if _, err := exec.LookPath(sh); err != nil {
			continue
		}
		out, err := exec.Command(sh, "-c", RemoteCommand(script)).CombinedOutput()
		if err != nil || string(out) != "/tmp/my dir\n" {
			t.Errorf("%s: %q %v", sh, out, err)
		}
	}
}

func TestATimedCommandEndsAtItsTimeoutEvenWithChildren(t *testing.T) {
	start := time.Now()
	_, err := (&Local{}).Run(context.Background(), Cmd{Argv: []string{"sh", "-c", "sleep 20 & sleep 30"}, Timeout: time.Second})
	if d := time.Since(start); d > 5*time.Second {
		t.Fatalf("a 1 s command took %s (%v)", d, err)
	}
	if err == nil {
		t.Fatal("a command past its timeout reported success")
	}
}

func TestACloseWhileConnectingLeavesNoConnectionRunning(t *testing.T) {
	for _, direct := range []bool{false, true} {
		DirectDefault = direct
		t.Cleanup(func() { DirectDefault = runtime.GOOS == "windows" })
		spec := os.Getenv("SWITCHBOARD_TEST_SSH")
		if spec == "" {
			t.Skip("SWITCHBOARD_TEST_SSH is not set")
		}
		f := strings.Fields(spec)
		s := NewSSH("test", f[len(f)-1], f[:len(f)-1])
		gate := filepath.Join(t.TempDir(), "gate")
		s.SetWake("touch " + Quote(gate) + "; sleep 1")
		s.Begin()
		for {
			if _, err := os.Stat(gate); err == nil {
				break
			}
			time.Sleep(10 * time.Millisecond)
		}
		s.Close()
		time.Sleep(3 * time.Second)
		s.mu.Lock()
		m := s.master
		s.mu.Unlock()
		if m != nil && m.Signal(syscall.Signal(0)) == nil {
			endProcess(m)
			t.Fatalf("direct %v: a connection made during Close is still running", direct)
		}
	}
}
