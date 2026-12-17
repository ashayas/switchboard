// Command tokenproxy lets term reach a switchboard -addr server, which only accepts connections that carry its sign-in cookie.
// It listens on -listen and forwards to the URL switchboard printed, adding the cookie from that URL's token.
package main

import (
	"flag"
	"log"
	"net/http"
	"net/http/httputil"
	"net/url"
)

func main() {
	listen := flag.String("listen", "127.0.0.1:0", "address to listen on")
	target := flag.String("target", "", "the URL switchboard printed, with its ?token=")
	flag.Parse()
	u, err := url.Parse(*target)
	if err != nil || u.Query().Get("token") == "" {
		log.Fatalf("-target needs switchboard's URL with ?token=, got %q", *target)
	}
	cookie := "switchboard=" + u.Query().Get("token")
	p := httputil.NewSingleHostReverseProxy(&url.URL{Scheme: "http", Host: u.Host})
	direct := p.Director
	p.Director = func(r *http.Request) {
		direct(r)
		r.Host = u.Host
		r.Header.Set("Cookie", cookie)
		r.Header.Set("Origin", "http://"+u.Host)
	}
	log.Fatal(http.ListenAndServe(*listen, p))
}
