package hostd

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io/fs"
	"os"
	"time"

	"switchboard/host"
)

const Version = 1

type Msg struct {
	ID     uint64          `json:"id,omitempty"`
	Op     string          `json:"op,omitempty"`
	Ev     string          `json:"ev,omitempty"`
	Err    string          `json:"err,omitempty"`
	Kind   string          `json:"kind,omitempty"`
	Proc   string          `json:"proc,omitempty"`
	Seq    uint64          `json:"seq,omitempty"`
	Data   []byte          `json:"data,omitempty"`
	Args   json.RawMessage `json:"args,omitempty"`
	Res    json.RawMessage `json:"res,omitempty"`
	Part   bool            `json:"part,omitempty"`
	More   bool            `json:"more,omitempty"`
	Stream uint64          `json:"stream,omitempty"`
}

var PartSize = 256 << 10

const (
	kindNotExist = "notexist"
	kindOffline  = "offline"
	kindGone     = "gone"
)

var ErrGone = errors.New("the helper does not have that process")

func errKind(err error) string {
	switch {
	case errors.Is(err, fs.ErrNotExist):
		return kindNotExist
	case errors.Is(err, host.ErrOffline):
		return kindOffline
	case errors.Is(err, ErrGone):
		return kindGone
	}
	return ""
}

func kindErr(kind, msg string) error {
	switch kind {
	case kindNotExist:
		return &fs.PathError{Op: "open", Path: msg, Err: fs.ErrNotExist}
	case kindOffline:
		return host.ErrOffline
	case kindGone:
		return ErrGone
	}
	return errors.New(msg)
}

type Hello struct {
	Version int    `json:"version"`
	Build   string `json:"build"`
	Pid     int    `json:"pid"`
}

type Config struct {
	IdleKill time.Duration `json:"idleKill,omitempty"`
	Path     string        `json:"path,omitempty"`
	Env      []string      `json:"env,omitempty"`
}

type StartArgs struct {
	Spec host.Spec `json:"spec"`
}

type StartRes struct {
	Proc string `json:"proc"`
	Pid  int    `json:"pid"`
}

type ProcInfo struct {
	Proc    string    `json:"proc"`
	Key     string    `json:"key"`
	Note    string    `json:"note,omitempty"`
	InSeq   uint64    `json:"inSeq,omitempty"`
	Pid     int       `json:"pid"`
	Seq     uint64    `json:"seq"`
	Exited  bool      `json:"exited"`
	Started time.Time `json:"started"`
	Cut     bool      `json:"cut"`
}

type ExitInfo struct {
	Err    string `json:"err,omitempty"`
	Stderr string `json:"stderr,omitempty"`
	Reaped bool   `json:"reaped,omitempty"`
}

type FileArgs struct {
	Path string      `json:"path"`
	To   string      `json:"to,omitempty"`
	Max  int64       `json:"max,omitempty"`
	Off  int64       `json:"off,omitempty"`
	Data []byte      `json:"data,omitempty"`
	Mode fs.FileMode `json:"mode,omitempty"`
}

type HTTPReq struct {
	Method string `json:"method"`
	Path   string `json:"path"`
	Type   string `json:"type,omitempty"`
	Accept string `json:"accept,omitempty"`
	Body   []byte `json:"body,omitempty"`
}

type HTTPRes struct {
	Status int    `json:"status"`
	Type   string `json:"type,omitempty"`
	Body   []byte `json:"body,omitempty"`
}

type LogLine struct {
	Seq  uint64 `json:"s"`
	In   bool   `json:"i,omitempty"`
	Data []byte `json:"d"`
}

func BuildOf(binary []byte) string {
	sum := sha256.Sum256(binary)
	return hex.EncodeToString(sum[:8])
}

func SelfBuild() string {
	exe, err := os.Executable()
	if err != nil {
		return "unknown"
	}
	b, err := os.ReadFile(exe)
	if err != nil {
		return "unknown"
	}
	return BuildOf(b)
}
