package main

import (
	"context"
	"io"
	"strings"
	"time"

	"switchboard/host"
	"switchboard/hostd"
)

func (h *Hub) containerHost(c HostConfig) (host.Host, error) {
	d := host.NewDocker(c.Name, c.Context, c.Container, c.User, c.Folder)
	dial := func(ctx context.Context) (io.ReadWriteCloser, error) {
		d.Begin()
		if err := waitConnected(ctx, d); err != nil {
			return nil, err
		}
		exe, dir, err := installHelper(ctx, d)
		if err != nil {
			return nil, err
		}
		if err := d.Detached(ctx, []string{exe, "daemon", dir}); err != nil {
			return nil, err
		}
		return startPipe(d.Command("exec " + host.Quote(exe) + " connect " + host.Quote(dir)))
	}
	hh := hostd.NewHost(c.Name, d, "", dial)
	hh.IdleKill = c.quietLimit()
	return hh, nil
}

func isContainer(on string) bool {
	if on == "" {
		return false
	}
	hh, ok := hosts.get(on).(*hostd.Host)
	if !ok {
		return false
	}
	_, docker := hh.Base.(*host.Docker)
	return docker
}

func runsAsRoot(on string) bool {
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	out, err := host.Output(ctx, hosts.get(on), host.Cmd{Argv: []string{"id", "-u"}})
	return err == nil && strings.TrimSpace(string(out)) == "0"
}
