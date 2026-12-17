package main

import (
	"context"
	"encoding/json"
	"fmt"
	"log"
	"os"
	"path/filepath"
	"strings"
	"time"

	"switchboard/lisp"
)

const (
	scriptStoreFile = "script-state.json"
	scriptStoreKeys = 500
	scriptStoreVal  = 8 << 10
	awaitDefault    = time.Hour
	awaitMax        = 4 * time.Hour
)

type startHandle struct {
	origin string
	done   chan struct{}
	turn   chan struct{}
	a      *Agent
	err    error
}

func (s *startHandle) String() string { return "#<start " + s.origin + ">" }

type scriptParentKey struct{}

type onAgentKey struct{}

func withScriptParent(ctx context.Context, origin string) context.Context {
	return context.WithValue(ctx, scriptParentKey{}, origin)
}

func startParent(ctx context.Context) string {
	if s, _ := ctx.Value(scriptParentKey{}).(string); s != "" {
		return s
	}
	return "dispatcher"
}

func withOnAgent(ctx context.Context, f func(*Agent)) context.Context {
	return context.WithValue(ctx, onAgentKey{}, f)
}

func onAgent(ctx context.Context, a *Agent) {
	if f, _ := ctx.Value(onAgentKey{}).(func(*Agent)); f != nil {
		f(a)
	}
}

func reportsToDispatcher(parent string) bool {
	return parent == "dispatcher" || strings.HasPrefix(parent, "script:")
}

func (sh *scriptHost) addWaiter(a *Agent, ch chan struct{}) {
	sh.mu.Lock()
	sh.waiters[a] = append(sh.waiters[a], ch)
	sh.mu.Unlock()
}

func (sh *scriptHost) dropWaiter(a *Agent, ch chan struct{}) {
	sh.mu.Lock()
	defer sh.mu.Unlock()
	list := sh.waiters[a]
	for i, c := range list {
		if c == ch {
			sh.waiters[a] = append(list[:i:i], list[i+1:]...)
			break
		}
	}
	if len(sh.waiters[a]) == 0 {
		delete(sh.waiters, a)
	}
}

func (sh *scriptHost) turnEnded(a *Agent) {
	if sh == nil {
		return
	}
	sh.mu.Lock()
	list := sh.waiters[a]
	delete(sh.waiters, a)
	sh.mu.Unlock()
	for _, ch := range list {
		select {
		case ch <- struct{}{}:
		default:
		}
	}
}

func awaitChan(ch <-chan struct{}, d time.Duration) error {
	select {
	case <-ch:
		return nil
	case <-time.After(d):
		return fmt.Errorf("sb/await timed out after %s", d)
	}
}

func awaitTimeout(opts any) (time.Duration, error) {
	if opts == nil {
		return awaitDefault, nil
	}
	m, ok := opts.(*lisp.Map)
	if !ok {
		return 0, fmt.Errorf("sb/await takes {:timeout seconds} as its options")
	}
	v, _ := m.Get(lisp.Keyword("timeout"))
	if v == nil {
		return awaitDefault, nil
	}
	var secs float64
	switch x := v.(type) {
	case int64:
		secs = float64(x)
	case float64:
		secs = x
	default:
		return 0, fmt.Errorf(":timeout is a number of seconds")
	}
	return min(time.Duration(secs*float64(time.Second)), awaitMax), nil
}

func (sh *scriptHost) startArgs(m *lisp.Map) (map[string]any, error) {
	keys := map[string]string{"title": "title", "folder": "folder", "prompt": "prompt", "goal": "goal", "operator": "operator",
		"host": "host", "account": "account", "agent": "agent", "mode": "permission_mode", "model": "model", "effort": "effort", "base": "base"}
	args := map[string]any{}
	for _, k := range m.Keys() {
		kw, ok := k.(lisp.Keyword)
		v, _ := m.Get(k)
		if ok && kw == "worktree" {
			b, isBool := v.(bool)
			if !isBool {
				return nil, fmt.Errorf("sb/start! :worktree is true or false")
			}
			args["worktree"] = b
			continue
		}
		arg, known := keys[string(kw)]
		if !ok || !known {
			return nil, fmt.Errorf("sb/start! does not take %s; it takes :title :folder :prompt :goal :operator :host :account :agent :mode :model :effort :base :worktree", lisp.Pr(k))
		}
		if v == nil {
			continue
		}
		s, isStr := v.(string)
		if !isStr {
			if kv, isKw := v.(lisp.Keyword); isKw {
				s = string(kv)
			} else {
				return nil, fmt.Errorf("sb/start! :%s must be a string", kw)
			}
		}
		args[arg] = s
	}
	for _, k := range []string{"title", "folder", "prompt"} {
		if s, _ := args[k].(string); strings.TrimSpace(s) == "" {
			return nil, fmt.Errorf("sb/start! needs :%s", k)
		}
	}
	if p, _ := args["prompt"].(string); strings.HasPrefix(strings.TrimSpace(p), "[switchboard]") {
		return nil, fmt.Errorf("sb/start! cannot send a prompt that starts with [switchboard]")
	}
	return args, nil
}

func (sh *scriptHost) startSession(args map[string]any, origin string) *startHandle {
	hd := &startHandle{origin: origin, done: make(chan struct{}), turn: make(chan struct{}, 1)}
	go func() {
		defer close(hd.done)
		m := sh.h.mcpServer()
		if m == nil {
			hd.err = fmt.Errorf("Switchboard's tool server is not running")
			return
		}
		ctx := withScriptParent(context.Background(), origin)
		ctx = withOnAgent(ctx, func(a *Agent) {
			hd.a = a
			sh.addWaiter(a, hd.turn)
		})
		if _, err := m.callCtx(ctx, "start_session", args); err != nil {
			hd.err = err
			log.Printf("scripts: %s could not start %v: %v", origin, args["title"], err)
			if v := sh.h.mainView(); v != nil {
				text := fmt.Sprintf("Your script %s could not start %v: %v", strings.TrimPrefix(origin, "script:"), args["title"], err)
				v.s.Update(func() { v.toast(text) })
			}
		}
	}()
	return hd
}

func (sh *scriptHost) storePath() string { return filepath.Join(sh.dir, scriptStoreFile) }

func (sh *scriptHost) loadStore() {
	if sh.store != nil {
		return
	}
	sh.store = map[string]map[string]string{}
	if b, err := os.ReadFile(sh.storePath()); err == nil {
		_ = json.Unmarshal(b, &sh.store)
	}
}

func (sh *scriptHost) saveStore() {
	b, _ := json.MarshalIndent(sh.store, "", "  ")
	tmp := sh.storePath() + ".tmp"
	if err := os.WriteFile(tmp, b, 0o600); err != nil {
		log.Printf("scripts: save the store: %v", err)
		return
	}
	_ = os.Rename(tmp, sh.storePath())
}

func (sh *scriptHost) storeGet(file string, k any) (any, bool) {
	sh.loadStore()
	raw, ok := sh.store[file][lisp.Pr(k)]
	if !ok {
		return nil, false
	}
	v, err := lisp.ReadData(raw)
	if err != nil {
		return nil, false
	}
	return v, true
}

func storable(v any) error {
	switch x := v.(type) {
	case nil, bool, int64, float64, string, lisp.Keyword:
		return nil
	case lisp.Vector, *lisp.List, *lisp.Map, *lisp.Set:
		items := []any{}
		switch c := x.(type) {
		case lisp.Vector:
			items = c
		case *lisp.List:
			items = c.Items
		case *lisp.Map:
			for _, k := range c.Keys() {
				val, _ := c.Get(k)
				items = append(items, k, val)
			}
		case *lisp.Set:
			items = c.Items()
		}
		for _, it := range items {
			if err := storable(it); err != nil {
				return err
			}
		}
		return nil
	}
	return fmt.Errorf("a %s cannot be stored; store numbers, strings, keywords and collections of them", lisp.TypeName(v))
}

func (sh *scriptHost) storePut(file string, k, v any) error {
	if err := storable(k); err != nil {
		return err
	}
	if err := storable(v); err != nil {
		return err
	}
	sh.loadStore()
	key, val := lisp.Pr(k), lisp.Pr(v)
	if len(val) > scriptStoreVal || len(key) > 1024 {
		return fmt.Errorf("a stored value is at most %d bytes", scriptStoreVal)
	}
	m := sh.store[file]
	if m == nil {
		m = map[string]string{}
		sh.store[file] = m
	}
	if _, ok := m[key]; !ok && len(m) >= scriptStoreKeys {
		return fmt.Errorf("%s already stores %d keys, the limit", file, scriptStoreKeys)
	}
	if v == nil {
		delete(m, key)
	} else {
		m[key] = val
	}
	sh.saveStore()
	return nil
}

func (sh *scriptHost) installWork(env *scriptEnv) {
	in := env.in
	h := sh.h
	in.DefFn("sb/start!", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/start!", a, 1, 1); err != nil {
			return nil, err
		}
		m, ok := a[0].(*lisp.Map)
		if !ok {
			return nil, fmt.Errorf("sb/start! takes a map such as {:title ... :folder ... :prompt ...}")
		}
		args, err := sh.startArgs(m)
		if err != nil {
			return nil, err
		}
		if sh.call == nil || !sh.call.canWait {
			if sh.dry() {
				return nil, nil
			}
			return nil, fmt.Errorf("sb/start! works only in event handlers, commands, keys and timers")
		}
		sh.mu.Lock()
		ok = allowRate(&sh.starts, 6, 10*time.Minute)
		sh.mu.Unlock()
		if !ok {
			return nil, fmt.Errorf("sb/start! is limited to 6 sessions in 10 minutes")
		}
		return sh.startSession(args, scriptOrigin(sh.call.file)), nil
	})
	in.DefFn("sb/await", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/await", a, 1, 2); err != nil {
			return nil, err
		}
		var opts any
		if len(a) == 2 {
			opts = a[1]
		}
		d, err := awaitTimeout(opts)
		if err != nil {
			return nil, err
		}
		if sh.dry() {
			return nil, nil
		}
		var ag *Agent
		switch x := a[0].(type) {
		case *startHandle:
			if err := sh.park(in, func() error {
				if err := awaitChan(x.done, d); err != nil {
					return err
				}
				if x.err != nil {
					return x.err
				}
				return awaitChan(x.turn, d)
			}); err != nil {
				return nil, err
			}
			ag = x.a
		case nil:
			return nil, fmt.Errorf("sb/await needs what sb/start! returned, or a session")
		default:
			if ag, err = sh.agentArg("sb/await", a[0]); err != nil {
				return nil, err
			}
			ch := make(chan struct{}, 1)
			sh.addWaiter(ag, ch)
			err := sh.park(in, func() error { return awaitChan(ch, d) })
			sh.dropWaiter(ag, ch)
			if err != nil {
				return nil, err
			}
		}
		return scriptSession(h, ag, ag.Snapshot()), nil
	})
	in.DefFn("sb/get", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/get", a, 1, 2); err != nil {
			return nil, err
		}
		if v, ok := sh.storeGet(sh.callFile(), a[0]); ok {
			return v, nil
		}
		if len(a) == 2 {
			return a[1], nil
		}
		return nil, nil
	})
	in.DefFn("sb/put!", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/put!", a, 2, 2); err != nil {
			return nil, err
		}
		if sh.dry() {
			return a[1], nil
		}
		return a[1], sh.storePut(sh.callFile(), a[0], a[1])
	})
	in.DefFn("sb/once", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/once", a, 1, 1); err != nil {
			return nil, err
		}
		if _, seen := sh.storeGet(sh.callFile(), lisp.Vector{lisp.Keyword("once"), a[0]}); seen {
			return false, nil
		}
		if sh.dry() {
			return true, nil
		}
		return true, sh.storePut(sh.callFile(), lisp.Vector{lisp.Keyword("once"), a[0]}, true)
	})
}

func (sh *scriptHost) callFile() string {
	if sh.call != nil && sh.call.file != "" {
		return sh.call.file
	}
	return scriptInit
}
