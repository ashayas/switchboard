package main

import (
	"cmp"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"log"
	"math"
	"strings"
	"time"

	"switchboard/host"
)

const usageEvery = 5 * time.Minute

type Login struct {
	ID       string
	Org      string
	SignedIn bool
	Known    bool
}

func (h *Hub) usageWhy(key string) string {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.limitWhy[key]
}

func (h *Hub) setUsageWhy(key, why string) {
	h.mu.Lock()
	if h.limitWhy == nil {
		h.limitWhy = map[string]string{}
	}
	if why == "" {
		delete(h.limitWhy, key)
	} else {
		h.limitWhy[key] = why
	}
	h.mu.Unlock()
}

func (h *Hub) loginOf(key string) Login {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.logins[key]
}

func (h *Hub) setLogin(key string, l Login) {
	h.mu.Lock()
	if h.logins == nil {
		h.logins = map[string]Login{}
	}
	h.logins[key] = l
	h.mu.Unlock()
}

func loginID(email, org string) string {
	sum := sha256.Sum256([]byte(strings.ToLower(strings.TrimSpace(email)) + "\x00" + org))
	return hex.EncodeToString(sum[:6])
}

func loginRow(l Login) any {
	switch {
	case !l.Known:
		return "unknown"
	case !l.SignedIn:
		return "not signed in"
	}
	return map[string]any{"id": l.ID, "organization": l.Org}
}

type usageWindow struct {
	Utilization        *float64 `json:"utilization"`
	UtilizationPrecise *float64 `json:"utilization_precise"`
	ResetsAt           *string  `json:"resets_at"`
}

type claudeUsageReply struct {
	Type     string `json:"type"`
	Response struct {
		Subtype   string `json:"subtype"`
		RequestID string `json:"request_id"`
		Error     string `json:"error"`
		Response  struct {
			Account *struct {
				Email        string `json:"email"`
				Organization string `json:"organization"`
			} `json:"account"`
			Available  *bool `json:"rate_limits_available"`
			RateLimits *struct {
				FiveHour *usageWindow `json:"five_hour"`
				SevenDay *usageWindow `json:"seven_day"`
			} `json:"rate_limits"`
		} `json:"response"`
	} `json:"response"`
}

func (w *usageWindow) percent() (float64, bool) {
	if w == nil {
		return 0, false
	}
	if w.UtilizationPrecise != nil {
		return math.Round(*w.UtilizationPrecise*10) / 10, true
	}
	if w.Utilization != nil {
		return *w.Utilization, true
	}
	return 0, false
}

func (w *usageWindow) resets() time.Time {
	if w == nil || w.ResetsAt == nil {
		return time.Time{}
	}
	t, _ := time.Parse(time.RFC3339Nano, *w.ResetsAt)
	return t
}

func (h *Hub) applyClaudeUsage(key string, initLine, usageLine []byte) {
	var in, us claudeUsageReply
	_ = json.Unmarshal(initLine, &in)
	_ = json.Unmarshal(usageLine, &us)
	login := Login{Known: in.Response.Subtype == "success"}
	if a := in.Response.Response.Account; a != nil && a.Email != "" {
		login.SignedIn, login.ID, login.Org = true, loginID(a.Email, a.Organization), a.Organization
	}
	h.setLogin(key, login)
	r := us.Response
	switch {
	case r.Subtype != "success":
		h.setUsageWhy(key, "claude could not read usage: "+host.Redact(cmp.Or(r.Error, "no answer")))
		return
	case login.Known && !login.SignedIn:
		h.setUsageWhy(key, "not signed in to Claude on this account; sign in with /login in a session on it")
		return
	case r.Response.Available != nil && !*r.Response.Available:
		h.setUsageWhy(key, "this login has no plan usage limits (an API key or a third-party provider)")
		return
	case r.Response.RateLimits == nil:
		h.setUsageWhy(key, "the Claude usage endpoint gave no reading")
		return
	}
	five, week := r.Response.RateLimits.FiveHour, r.Response.RateLimits.SevenDay
	fp, hasFive := five.percent()
	wp, hasWeek := week.percent()
	if !hasFive && !hasWeek {
		h.setUsageWhy(key, "the Claude usage endpoint listed no five-hour or weekly window")
		return
	}
	h.setLimits(key, func(l *Limits) {
		l.Five, l.HasFive, l.FiveResets = fp, hasFive, five.resets()
		l.Week, l.HasWeek, l.WeekResets = wp, hasWeek, week.resets()
	})
}

func (h *Hub) readClaudeLimits(on string) {
	h.mu.Lock()
	if h.usageReading == nil {
		h.usageReading = map[string]bool{}
	}
	busy := h.usageReading[on]
	h.usageReading[on] = true
	h.mu.Unlock()
	if busy {
		return
	}
	defer func() {
		h.mu.Lock()
		delete(h.usageReading, on)
		h.mu.Unlock()
	}()
	set := h.Settings()
	for _, name := range append([]string{""}, accountNamesOf(set.accounts(on))...) {
		if !set.covers(on, name, "claude") {
			continue
		}
		key := accountKey(Meta{Provider: "claude", Host: on, Account: name})
		env := set.accountEnv(on, name)
		if err := h.claudeReady(on, env); err != nil {
			h.setUsageWhy(key, err.Error())
			continue
		}
		initLine, usageLine, err := h.askClaudeUsage(on, env)
		if err != nil {
			why := "could not run claude to read usage: " + host.Redact(err.Error())
			log.Printf("claude limits on %s for %s: %s", hostLabel(on), cmp.Or(name, "the default account"), why)
			h.setUsageWhy(key, why)
			continue
		}
		h.applyClaudeUsage(key, initLine, usageLine)
	}
}

func (h *Hub) claudeReady(on string, env []string) error {
	if on == "" {
		if checkBin(h, "claude") != nil {
			return errors.New("claude is not installed on " + hostLabel(""))
		}
		return nil
	}
	if hostState(on) != host.Connected {
		return errors.New(on + " is not connected")
	}
	p, err := whichOn(on, env, "claude")
	if err != nil {
		return errors.New("could not look for claude on " + on + ": " + host.Redact(err.Error()))
	}
	if p == "" {
		return errors.New("claude is not installed on " + on)
	}
	return nil
}

func (h *Hub) askClaudeUsage(on string, env []string) ([]byte, []byte, error) {
	req := func(id string, r map[string]any) string {
		b, _ := json.Marshal(map[string]any{"type": "control_request", "request_id": id, "request": r})
		return string(b)
	}
	lines := []string{
		req("usage-init", map[string]any{"subtype": "initialize"}),
		req("usage", map[string]any{"subtype": "get_usage", "skip_behaviors": true}),
	}
	var initLine, usageLine []byte
	argv := []string{h.binFor(on, "claude"), "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--strict-mcp-config"}
	_, err := h.oneShot(on, env, argv, "", lines, 45*time.Second, func(b []byte) bool {
		var m claudeUsageReply
		if json.Unmarshal(b, &m) != nil || m.Type != "control_response" {
			return false
		}
		switch m.Response.RequestID {
		case "usage-init":
			initLine = append([]byte(nil), b...)
		case "usage":
			usageLine = append([]byte(nil), b...)
		}
		return initLine != nil && usageLine != nil
	})
	if err != nil {
		return nil, nil, err
	}
	return initLine, usageLine, nil
}

func (h *Hub) readAllClaudeLimits() {
	go h.readClaudeLimits("")
	for _, c := range h.Settings().Hosts {
		if hostState(c.Name) == host.Connected {
			go h.readClaudeLimits(c.Name)
		}
	}
}

func (h *Hub) watchUsage() {
	h.watchingUsage.Store(true)
	h.readAllClaudeLimits()
	for range time.Tick(usageEvery) {
		h.readAllClaudeLimits()
	}
}

func accountsOf(s Settings) string {
	all := map[string][]Account{"": s.Accounts}
	for _, c := range s.Hosts {
		all[c.Name] = c.Accounts
	}
	b, _ := json.Marshal(all)
	return string(b)
}
