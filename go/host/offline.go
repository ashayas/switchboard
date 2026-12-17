package host

import (
	"context"
	"io/fs"

	"switchboard/sys"
)

type Offline struct{}

func (Offline) Name() string                                                 { return "" }
func (Offline) IsLocal() bool                                                { return false }
func (Offline) State() State                                                 { return Unreachable }
func (Offline) Info(context.Context) (Info, error)                           { return Info{}, ErrOffline }
func (Offline) Run(context.Context, Cmd) (Result, error)                     { return Result{}, ErrOffline }
func (Offline) Start(Spec, func([]byte)) (Proc, error)                       { return nil, ErrOffline }
func (Offline) ReadFile(context.Context, string, int64) ([]byte, error)      { return nil, ErrOffline }
func (Offline) WriteFile(context.Context, string, []byte, fs.FileMode) error { return ErrOffline }
func (Offline) Stat(context.Context, string) (FileInfo, error)               { return FileInfo{}, ErrOffline }
func (Offline) Remove(context.Context, string) error                         { return ErrOffline }
func (Offline) RemoveAll(context.Context, string) error                      { return ErrOffline }
func (Offline) MkdirAll(context.Context, string, fs.FileMode) error          { return ErrOffline }
func (Offline) RealPath(context.Context, string) (string, error)             { return "", ErrOffline }
func (Offline) CopyFile(context.Context, string, string) error               { return ErrOffline }
func (Offline) TempFile(context.Context, string) (string, error)             { return "", ErrOffline }
func (Offline) Load(context.Context) (sys.Load, error)                       { return sys.Load{}, ErrOffline }
func (Offline) Usage(context.Context, []int) (map[int]sys.Usage, error)      { return nil, ErrOffline }
func (Offline) Relay(context.Context, int) (int, error)                      { return 0, ErrOffline }

func (Offline) ReadAt(context.Context, string, int64, int) ([]byte, error) { return nil, ErrOffline }
func (Offline) Append(context.Context, string, []byte) error               { return ErrOffline }
