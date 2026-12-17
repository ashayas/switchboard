package main

import (
	"crypto/subtle"
	"errors"
	"net"
	"net/http"
	"time"

	caution "github.com/nullentropy/caution"
)

const browserCookie = "switchboard"

type browserServer struct {
	addr        string
	token       string
	fingerprint string
	opts        caution.Options
}

func newBrowserServer(addr string) (*browserServer, error) {
	host, port, err := net.SplitHostPort(addr)
	if err != nil {
		return nil, err
	}
	if host == "" {
		host = "127.0.0.1"
	}
	b := &browserServer{addr: net.JoinHostPort(host, port), token: newToken()}
	b.opts.Authorize = func(r *http.Request) (any, error) {
		if !b.signedIn(r) {
			return nil, errors.New("no switchboard token")
		}
		return "owner", nil
	}
	if ip := net.ParseIP(host); ip == nil || !ip.IsUnspecified() {
		b.opts.AllowedOrigins = []string{"https://" + b.addr}
		if host == "127.0.0.1" || host == "::1" {
			b.opts.AllowedOrigins = append(b.opts.AllowedOrigins, "https://"+net.JoinHostPort("localhost", port))
		}
	}
	return b, nil
}

func (b *browserServer) url() string {
	return "https://" + b.addr + "/?token=" + b.token
}

func (b *browserServer) matches(s string) bool {
	return subtle.ConstantTimeCompare([]byte(s), []byte(b.token)) == 1
}

func (b *browserServer) signedIn(r *http.Request) bool {
	c, err := r.Cookie(browserCookie)
	return err == nil && b.matches(c.Value)
}

func (b *browserServer) page(w http.ResponseWriter, r *http.Request) {
	if t := r.URL.Query().Get("token"); t != "" && b.matches(t) {
		http.SetCookie(w, &http.Cookie{Name: browserCookie, Value: b.token, Path: "/", HttpOnly: true, Secure: true, SameSite: http.SameSiteStrictMode})
		http.Redirect(w, r, "/", http.StatusFound)
		return
	}
	if !b.signedIn(r) {
		http.Error(w, "Open the link Switchboard printed when it started.", http.StatusUnauthorized)
		return
	}
	caution.HostPage(w, r)
}

func (b *browserServer) serve(mount caution.MountFunc) error {
	caution.ServeTerminal()
	http.HandleFunc("/", b.page)
	return caution.ServeOpts(b.addr, mount, b.opts)
}

const oldCopyExitWait = 5 * time.Second

func waitForPortHeldByTheOldCopy(addr string) {
	deadline := time.Now().Add(oldCopyExitWait)
	for {
		l, err := net.Listen("tcp", addr)
		if err == nil {
			l.Close()
			return
		}
		if time.Now().After(deadline) {
			return
		}
		time.Sleep(50 * time.Millisecond)
	}
}
