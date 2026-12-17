package main

import (
	"context"
	"crypto/sha256"
	"embed"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"

	"switchboard/host"
	"switchboard/hostd"
)

//go:embed all:hostdbin
var helperFS embed.FS

func helperName(goos, arch string) string { return "switchboard-hostd-" + goos + "-" + arch }

func helperBinary(goos, arch string) ([]byte, error) {
	name := helperName(goos, arch)
	if dir := os.Getenv("SWITCHBOARD_HOSTD_DIR"); dir != "" {
		return os.ReadFile(filepath.Join(dir, name))
	}
	b, err := helperFS.ReadFile("hostdbin/" + name)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, fmt.Errorf("this Switchboard has no helper for %s/%s; set the host to plain ssh in Settings > Hosts", goos, arch)
	}
	return b, err
}

func helperBundled() bool {
	if dir := os.Getenv("SWITCHBOARD_HOSTD_DIR"); dir != "" {
		m, _ := filepath.Glob(filepath.Join(dir, "switchboard-hostd-*"))
		return len(m) > 0
	}
	entries, _ := helperFS.ReadDir("hostdbin")
	for _, e := range entries {
		if strings.HasPrefix(e.Name(), "switchboard-hostd-") {
			return true
		}
	}
	return false
}

func installHelper(ctx context.Context, base host.Host) (exe, dir string, err error) {
	info, err := base.Info(ctx)
	if err != nil {
		return "", "", err
	}
	bin, err := helperBinary(info.OS, info.Arch)
	if err != nil {
		return "", "", err
	}
	sum := sha256.Sum256(bin)
	want := hex.EncodeToString(sum[:])
	dir = info.Data + "/switchboard/hostd/" + hostd.BuildOf(bin)
	exe = dir + "/switchboard-hostd"
	check := func() string {
		out, err := host.Output(ctx, base, host.Cmd{Argv: []string{"sh", "-c",
			`[ -x "$1" ] || exit 0; (sha256sum "$1" 2>/dev/null || shasum -a 256 "$1") | cut -d' ' -f1`, "sh", exe}})
		if err != nil {
			return ""
		}
		return strings.TrimSpace(string(out))
	}
	if check() == want {
		return exe, dir, nil
	}
	if err := base.MkdirAll(ctx, dir, 0o700); err != nil {
		return "", "", fmt.Errorf("make the helper folder: %w", err)
	}
	if _, local := base.(*host.Docker); local {
		err = base.WriteFile(ctx, exe, bin, 0o755)
	} else {
		err = uploadResumable(context.Background(), base, exe, bin, 1<<20)
	}
	if err != nil {
		return "", "", fmt.Errorf("copy the helper: %w", err)
	}
	if got := check(); got != want {
		_ = base.Remove(context.Background(), exe)
		return "", "", fmt.Errorf("the helper copied to %s does not match its checksum", exe)
	}
	return exe, dir, nil
}

func uploadResumable(ctx context.Context, base host.Host, path string, data []byte, chunk int) error {
	part := path + ".part"
	off := 0
	if st, err := base.Stat(ctx, part); err == nil && !st.Dir && st.Size <= int64(len(data)) {
		off = int(st.Size)
	} else if err == nil {
		_ = base.Remove(ctx, part)
	}
	for off < len(data) {
		n := min(chunk, len(data)-off)
		cctx, cancel := context.WithTimeout(ctx, 5*time.Minute)
		err := base.Append(cctx, part, data[off:off+n])
		cancel()
		if err != nil {
			return err
		}
		off += n
	}
	out, err := host.Output(ctx, base, host.Cmd{Argv: []string{"sh", "-c", `chmod 755 "$1" && mv -f "$1" "$2"`, "sh", part, path}})
	if err != nil {
		return fmt.Errorf("%w: %s", err, strings.TrimSpace(string(out)))
	}
	return nil
}

type cmdPipe struct {
	cmd *exec.Cmd
	io.Reader
	in io.WriteCloser
}

func (p *cmdPipe) Write(b []byte) (int, error) { return p.in.Write(b) }

func (p *cmdPipe) Close() error {
	_ = p.in.Close()
	done := make(chan struct{})
	go func() { _ = p.cmd.Wait(); close(done) }()
	select {
	case <-done:
	case <-time.After(3 * time.Second):
		_ = p.cmd.Process.Kill()
		<-done
	}
	return nil
}

func startPipe(argv []string) (io.ReadWriteCloser, error) {
	cmd := exec.Command(argv[0], argv[1:]...)
	in, err := cmd.StdinPipe()
	if err != nil {
		return nil, err
	}
	out, err := cmd.StdoutPipe()
	if err != nil {
		return nil, err
	}
	cmd.Stderr = &host.Tail{Max: 4096}
	if err := cmd.Start(); err != nil {
		return nil, err
	}
	return &cmdPipe{cmd: cmd, Reader: out, in: in}, nil
}

func waitConnected(ctx context.Context, h host.Host) error {
	for h.State() != host.Connected {
		select {
		case <-ctx.Done():
			if e, ok := h.(interface{ LastError() string }); ok && e.LastError() != "" {
				return errors.New(e.LastError())
			}
			return ctx.Err()
		case <-time.After(100 * time.Millisecond):
		}
	}
	return nil
}

func (h *Hub) withHelper(s *host.SSH, c HostConfig) host.Host {
	if (c.PlainSSH && !s.Direct) || !helperBundled() {
		return s
	}
	dial := func(ctx context.Context) (io.ReadWriteCloser, error) {
		s.Begin()
		if err := waitConnected(ctx, s); err != nil {
			return nil, err
		}
		exe, dir, err := installHelper(ctx, s)
		if err != nil {
			return nil, err
		}
		return startPipe(s.Command("exec " + host.Quote(exe) + " connect " + host.Quote(dir)))
	}
	hh := hostd.NewHost(c.Name, s, "", dial)
	hh.IdleKill = c.quietLimit()
	return hh
}

func (c HostConfig) quietLimit() time.Duration {
	if c.QuietHours > 0 {
		return time.Duration(c.QuietHours) * time.Hour
	}
	return hostd.IdleKill
}
