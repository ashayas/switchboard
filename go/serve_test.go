package main

import (
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"
)

func TestBrowserModeBindsLoopbackUnlessAHostIsGiven(t *testing.T) {
	for in, want := range map[string]string{
		":8790":          "127.0.0.1:8790",
		"localhost:8790": "localhost:8790",
		"0.0.0.0:42":     "0.0.0.0:42",
	} {
		b, err := newBrowserServer(in)
		if err != nil {
			t.Fatal(err)
		}
		if b.addr != want {
			t.Errorf("-addr %s binds %s, want %s", in, b.addr, want)
		}
	}
	b, _ := newBrowserServer(":8790")
	if !slices.Contains(b.opts.AllowedOrigins, "https://127.0.0.1:8790") || !slices.Contains(b.opts.AllowedOrigins, "https://localhost:8790") {
		t.Errorf("allowed origins %v", b.opts.AllowedOrigins)
	}
	if !strings.HasPrefix(b.url(), "https://") || !strings.Contains(b.url(), "token="+b.token) {
		t.Errorf("the printed link %s has no token", b.url())
	}
}

func TestBrowserModeRefusesAConnectionWithoutTheToken(t *testing.T) {
	b, err := newBrowserServer(":8790")
	if err != nil {
		t.Fatal(err)
	}
	r := httptest.NewRequest("GET", "/ws", nil)
	if _, err := b.opts.Authorize(r); err == nil {
		t.Fatal("a connection with no cookie was allowed")
	}
	r.AddCookie(&http.Cookie{Name: browserCookie, Value: "vogon-guess"})
	if _, err := b.opts.Authorize(r); err == nil {
		t.Fatal("a connection with a wrong cookie was allowed")
	}

	rec := httptest.NewRecorder()
	b.page(rec, httptest.NewRequest("GET", "/", nil))
	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("the page without a token answered %d", rec.Code)
	}

	rec = httptest.NewRecorder()
	b.page(rec, httptest.NewRequest("GET", "/?token="+b.token, nil))
	if rec.Code != http.StatusFound || rec.Header().Get("Location") != "/" {
		t.Fatalf("the page with the token answered %d to %q", rec.Code, rec.Header().Get("Location"))
	}
	cookies := rec.Result().Cookies()
	if len(cookies) != 1 || !cookies[0].HttpOnly || !cookies[0].Secure || cookies[0].SameSite != http.SameSiteStrictMode {
		t.Fatalf("cookies %+v", cookies)
	}
	r = httptest.NewRequest("GET", "/ws", nil)
	r.AddCookie(cookies[0])
	if _, err := b.opts.Authorize(r); err != nil {
		t.Fatalf("the cookie from the link was refused: %v", err)
	}
	rec = httptest.NewRecorder()
	r = httptest.NewRequest("GET", "/", nil)
	r.AddCookie(cookies[0])
	b.page(rec, r)
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), "app.js") {
		t.Fatalf("the page with the cookie answered %d", rec.Code)
	}
}
