package main

import (
	"context"
	"net"
	"slices"
	"strings"
	"switchboard/host"
	"switchboard/hostd"
	"time"
)

func (h *Hub) watchWake() {
	const tick = 5 * time.Second
	last, addrs := time.Now(), localAddrs()
	for range time.Tick(tick) {
		now, cur := time.Now(), localAddrs()
		woke := slept(last, now, tick)
		moved := !slices.Equal(cur, addrs)
		last, addrs = now, cur
		if woke || moved {
			h.reconnectAll()
		}
	}
}

func localAddrs() []string {
	list, err := net.InterfaceAddrs()
	if err != nil {
		return nil
	}
	var out []string
	for _, a := range list {
		if s := a.String(); !strings.HasPrefix(s, "127.") && !strings.HasPrefix(s, "::1") && !strings.HasPrefix(s, "fe80:") {
			out = append(out, s)
		}
	}
	slices.Sort(out)
	return out
}

func (h *Hub) reconnectAll() {
	for _, hh := range hosts.all() {
		switch x := hh.(type) {
		case *hostd.Host:
			go func() {
				if x.State() != host.Connected {
					x.Reconnect()
					return
				}
				ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
				defer cancel()
				if x.Ping(ctx) != nil {
					x.Refresh()
				}
			}()
		case interface{ Reconnect() }:
			go x.Reconnect()
		}
	}
}

func slept(last, now time.Time, tick time.Duration) bool {
	return now.Round(0).Sub(last.Round(0)) > 6*tick
}
