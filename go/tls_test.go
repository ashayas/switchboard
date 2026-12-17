package main

import (
	"crypto/tls"
	"crypto/x509"
	"errors"
	"io"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	caution "github.com/nullentropy/caution"
)

func TestSelfSignedReuse(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "tls")
	now := time.Now()
	names := []string{"localhost", "127.0.0.1", "heart-of-gold.local"}
	first := selfSignedPrint(t, dir, names, now)
	if again := selfSignedPrint(t, dir, names, now.Add(24*time.Hour)); again != first {
		t.Fatal("a second start made a new certificate")
	}
	info, err := os.Stat(filepath.Join(dir, "key.pem"))
	if err != nil || info.Mode().Perm() != 0o600 {
		t.Fatalf("key file %v %v", info, err)
	}
	if selfSignedPrint(t, dir, append(names, "magrathea.local"), now) == first {
		t.Fatal("a new host name kept a certificate that does not cover it")
	}
	moved := selfSignedPrint(t, dir, names, now)
	if selfSignedPrint(t, dir, names, now.Add(selfSignedLife-selfSignedRenewal/2)) == moved {
		t.Fatal("a certificate close to expiry was kept")
	}
}

func selfSignedPrint(t *testing.T, dir string, names []string, now time.Time) string {
	t.Helper()
	certFile, keyFile, err := ensureSelfSigned(dir, names, now)
	if err != nil {
		t.Fatal(err)
	}
	pair, err := tls.LoadX509KeyPair(certFile, keyFile)
	if err != nil {
		t.Fatal(err)
	}
	return fingerprint(pair.Certificate[0])
}

func TestTLSFlagsPair(t *testing.T) {
	b, _ := newBrowserServer(":8790")
	if err := b.useTLS("/dent/cert.pem", "", t.TempDir()); err == nil {
		t.Fatal("-tls-cert without -tls-key was accepted")
	}
}

func TestTLSUserCert(t *testing.T) {
	dir := t.TempDir()
	certFile, keyFile, err := ensureSelfSigned(filepath.Join(dir, "own"), []string{"deep-thought.local"}, time.Now())
	if err != nil {
		t.Fatal(err)
	}
	b, _ := newBrowserServer(":8790")
	if err := b.useTLS(certFile, keyFile, filepath.Join(dir, "made")); err != nil {
		t.Fatal(err)
	}
	if b.opts.TLSCert != certFile || b.opts.TLSKey != keyFile {
		t.Fatalf("served %s %s", b.opts.TLSCert, b.opts.TLSKey)
	}
	if _, err := os.Stat(filepath.Join(dir, "made")); !errors.Is(err, os.ErrNotExist) {
		t.Fatal("a self-signed certificate was made though one was given")
	}
}

func TestPlainHTTPRefused(t *testing.T) {
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	addr := l.Addr().String()
	l.Close()
	b, err := newBrowserServer(addr)
	if err != nil {
		t.Fatal(err)
	}
	if err := b.useTLS("", "", t.TempDir()); err != nil {
		t.Fatal(err)
	}
	go caution.ServeOpts(b.addr, func(*caution.Session) *caution.Node { return nil }, b.opts)
	for deadline := time.Now().Add(5 * time.Second); ; {
		c, err := net.Dial("tcp", b.addr)
		if err == nil {
			c.Close()
			break
		}
		if time.Now().After(deadline) {
			t.Fatal(err)
		}
		time.Sleep(20 * time.Millisecond)
	}

	res, err := http.Get("http://" + b.addr + "/?token=" + b.token)
	if err != nil {
		t.Fatal(err)
	}
	body, _ := io.ReadAll(res.Body)
	res.Body.Close()
	if res.StatusCode != http.StatusBadRequest || strings.Contains(string(body), b.token) || len(res.Cookies()) > 0 {
		t.Fatalf("plain HTTP answered %d %q", res.StatusCode, body)
	}

	var seen string
	pinned := &http.Client{Transport: &http.Transport{TLSClientConfig: &tls.Config{
		InsecureSkipVerify: true,
		VerifyPeerCertificate: func(raw [][]byte, _ [][]*x509.Certificate) error {
			seen = fingerprint(raw[0])
			return nil
		},
	}}}
	res, err = pinned.Get(b.url())
	if err != nil {
		t.Fatal(err)
	}
	res.Body.Close()
	if seen != b.fingerprint {
		t.Fatalf("served fingerprint %s, printed %s", seen, b.fingerprint)
	}
}
