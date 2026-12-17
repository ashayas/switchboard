package host

import (
	"context"
	"errors"
	"io/fs"
	"strconv"
	"strings"
	"time"

	"switchboard/sys"
)

type Cmd struct {
	Argv    []string
	Dir     string
	Env     []string
	Stdin   []byte
	Timeout time.Duration
	Max     int
}

type Result struct {
	Out, Err []byte
	Code     int
	Cut      bool
}

type Spec struct {
	Argv []string
	Dir  string
	Env  []string
	Low  bool
	Key  string
	Note string `json:",omitempty"`
}

type Proc interface {
	Write(line []byte) error
	CloseInput() error
	Done() <-chan struct{}
	Err() error
	Stderr() string
	Kill()
	Pid() int
	Lost() bool
}

type FileInfo struct {
	Dir  bool
	Size int64
	Mod  time.Time
}

type Info struct {
	OS, Arch string
	Home     string
	Temp     string
	Data     string
	Cores    int
	Shell    string
	Path     string
	Env      []string
}

type State int

const (
	Connected State = iota
	Connecting
	Unreachable
)

func (s State) String() string {
	switch s {
	case Connected:
		return "connected"
	case Connecting:
		return "connecting"
	}
	return "offline"
}

var ErrOffline = errors.New("host unreachable")

const IdleReason = "idle; Switchboard connects again when you use it"

var ErrNotExist = fs.ErrNotExist

type Host interface {
	Name() string
	IsLocal() bool
	State() State
	Info(ctx context.Context) (Info, error)

	Run(ctx context.Context, c Cmd) (Result, error)
	Start(s Spec, onLine func([]byte)) (Proc, error)

	ReadFile(ctx context.Context, path string, max int64) ([]byte, error)
	WriteFile(ctx context.Context, path string, data []byte, mode fs.FileMode) error
	Stat(ctx context.Context, path string) (FileInfo, error)
	Remove(ctx context.Context, path string) error
	RemoveAll(ctx context.Context, path string) error
	MkdirAll(ctx context.Context, path string, mode fs.FileMode) error
	RealPath(ctx context.Context, path string) (string, error)
	CopyFile(ctx context.Context, src, dst string) error
	TempFile(ctx context.Context, prefix string) (string, error)
	ReadAt(ctx context.Context, path string, off int64, n int) ([]byte, error)
	Append(ctx context.Context, path string, data []byte) error

	Load(ctx context.Context) (sys.Load, error)
	Usage(ctx context.Context, pids []int) (map[int]sys.Usage, error)
	Relay(ctx context.Context, port int) (int, error)
}

type Watcher interface {
	OnState(fn func(State))
}

type Closer interface {
	Close()
}

type ExitError struct {
	Code   int
	Stderr string
}

func (e *ExitError) Error() string {
	if e.Stderr != "" {
		return e.Stderr
	}
	return "exit status " + strconv.Itoa(e.Code)
}

func Output(ctx context.Context, h Host, c Cmd) ([]byte, error) {
	r, err := h.Run(ctx, c)
	if err != nil {
		return nil, err
	}
	if r.Code != 0 {
		return r.Out, &ExitError{Code: r.Code, Stderr: strings.TrimSpace(string(r.Err))}
	}
	return r.Out, nil
}

func ExpandHome(info Info, p string) string {
	if p == "~" {
		return info.Home
	}
	if len(p) > 1 && p[0] == '~' && p[1] == '/' && info.Home != "" {
		return info.Home + p[1:]
	}
	return p
}

var ChunkSize = 8 << 20

func CopyBetween(ctx context.Context, from Host, src string, to Host, dst string) error {
	var off int64
	for {
		b, err := from.ReadAt(ctx, src, off, ChunkSize)
		if err != nil {
			return err
		}
		if len(b) > 0 {
			if err := to.Append(ctx, dst, b); err != nil {
				return err
			}
		}
		if len(b) < ChunkSize {
			return nil
		}
		off += int64(len(b))
	}
}
