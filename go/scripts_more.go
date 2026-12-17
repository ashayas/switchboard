package main

import (
	"fmt"
	"log"
	"math"
	"slices"
	"sort"
	"strings"
	"time"

	"switchboard/lisp"
	"switchboard/uiscript"
)

const (
	everyMin     = 10 * time.Second
	afterMax     = 24 * time.Hour
	afterPending = 100
	filterUIWait = 150 * time.Millisecond
)

func toLisp(v any) any {
	switch x := v.(type) {
	case nil, bool, string, int64, float64, lisp.Keyword, *lisp.Map, lisp.Vector, *lisp.List, *lisp.Set:
		return x
	case int:
		return int64(x)
	case float32:
		return float64(x)
	case []string:
		out := make(lisp.Vector, len(x))
		for i, s := range x {
			out[i] = s
		}
		return out
	case []any:
		out := make(lisp.Vector, len(x))
		for i, it := range x {
			out[i] = toLisp(it)
		}
		return out
	case map[string]any:
		keys := make([]string, 0, len(x))
		for k := range x {
			keys = append(keys, k)
		}
		sort.Strings(keys)
		m := lisp.NewMap()
		for _, k := range keys {
			m = m.Assoc(lisp.Keyword(k), toLisp(x[k]))
		}
		return m
	case map[string]string:
		m := lisp.NewMap()
		for _, k := range slices.Sorted(mapKeys(x)) {
			m = m.Assoc(lisp.Keyword(k), x[k])
		}
		return m
	}
	return fmt.Sprint(v)
}

func mapKeys(m map[string]string) func(func(string) bool) {
	return func(yield func(string) bool) {
		for k := range m {
			if !yield(k) {
				return
			}
		}
	}
}

func toGo(v any) (any, error) {
	switch x := v.(type) {
	case nil, bool, string:
		return x, nil
	case int64:
		return float64(x), nil
	case float64:
		if math.IsNaN(x) || math.IsInf(x, 0) {
			return nil, fmt.Errorf("%v is not a number JSON can hold", x)
		}
		return x, nil
	case lisp.Keyword:
		return string(x), nil
	case lisp.Vector, *lisp.List, *lisp.Set:
		var items []any
		switch c := x.(type) {
		case lisp.Vector:
			items = c
		case *lisp.List:
			items = c.Items
		case *lisp.Set:
			items = c.Items()
		}
		out := make([]any, len(items))
		for i, it := range items {
			g, err := toGo(it)
			if err != nil {
				return nil, err
			}
			out[i] = g
		}
		return out, nil
	case *lisp.Map:
		out := map[string]any{}
		for _, k := range x.Keys() {
			val, _ := x.Get(k)
			g, err := toGo(val)
			if err != nil {
				return nil, err
			}
			out[lisp.Str(scriptName(k))] = g
		}
		return out, nil
	}
	return nil, fmt.Errorf("a %s cannot become JSON", lisp.TypeName(v))
}

func scriptDuration(name string, v any, least, most time.Duration) (time.Duration, error) {
	s, ok := v.(string)
	if !ok {
		return 0, fmt.Errorf("%s takes a duration such as \"30s\", \"5m\" or \"1h\"", name)
	}
	d, err := time.ParseDuration(strings.TrimSpace(s))
	if err != nil {
		return 0, fmt.Errorf("%s: bad duration %q; use 30s, 5m or 1h", name, s)
	}
	if d < least || d > most {
		return 0, fmt.Errorf("%s takes a duration from %s to %s", name, least, most)
	}
	return d, nil
}

func (sh *scriptHost) startTimers(env *scriptEnv) {
	env.stop = make(chan struct{})
	for _, r := range env.all("every", "") {
		r := r
		d, _ := time.ParseDuration(r.name)
		go func() {
			t := time.NewTicker(d)
			defer t.Stop()
			for {
				select {
				case <-env.stop:
					return
				case <-t.C:
					sh.post(func() {
						if sh.env != env {
							return
						}
						_, err := sh.invoke(env, r, budgetHandler, &scriptCall{canWait: true})
						sh.hookFailed(r, err)
					})
				}
			}
		}()
	}
}

func (sh *scriptHost) stopTimers(env *scriptEnv) {
	if env != nil && env.stop != nil {
		close(env.stop)
	}
}

func (sh *scriptHost) has(kind, name string) bool {
	if sh == nil || sh.work == nil {
		return false
	}
	sh.mu.Lock()
	defer sh.mu.Unlock()
	return slices.ContainsFunc(sh.items, func(it scriptItem) bool { return it.kind == kind && it.name == name })
}

type filterSpec struct {
	writable []string
	deny     bool
}

var filterSpecs = map[string]filterSpec{
	"permission-request": {nil, true},
	"report":             {[]string{"text"}, true},
	"notify":             {[]string{"title", "body"}, true},
	"send-message":       {[]string{"text"}, false},
	"pr-draft":           {[]string{"title", "body", "commit"}, false},
	"finish":             {nil, true},
	"pick-sprite":        {[]string{"sprite"}, false},
}

func filterMerge(name string, cur *lisp.Map, v any, r *scriptReg) (*lisp.Map, string, error) {
	spec := filterSpecs[name]
	switch x := v.(type) {
	case nil:
		return cur, "", nil
	case *denial:
		if !spec.deny {
			return cur, "", fmt.Errorf("the :%s filter at %s cannot deny; return nil or a changed map", name, r.where())
		}
		return cur, x.why, nil
	case string:
		if len(spec.writable) != 1 {
			return cur, "", fmt.Errorf("the :%s filter at %s returned a string; return a map", name, r.where())
		}
		return cur.Assoc(lisp.Keyword(spec.writable[0]), x), "", nil
	case *lisp.Map:
		out := cur
		for _, k := range x.Keys() {
			kw, _ := k.(lisp.Keyword)
			nv, _ := x.Get(k)
			ov, known := cur.Get(k)
			if !known {
				return cur, "", fmt.Errorf("the :%s filter at %s returned the unknown key %s", name, r.where(), lisp.Pr(k))
			}
			if !slices.Contains(spec.writable, string(kw)) {
				if !lisp.Equal(nv, ov) {
					return cur, "", fmt.Errorf("the :%s filter at %s changed :%s, which it cannot change", name, r.where(), kw)
				}
				continue
			}
			if _, ok := nv.(string); !ok {
				return cur, "", fmt.Errorf("the :%s filter at %s set :%s to a %s; it must be a string", name, r.where(), kw, lisp.TypeName(nv))
			}
			out = out.Assoc(k, nv)
		}
		return out, "", nil
	}
	return cur, "", fmt.Errorf("the :%s filter at %s returned a %s", name, r.where(), lisp.TypeName(v))
}

type filtered struct {
	out  *lisp.Map
	deny string
}

func (sh *scriptHost) filter(name string, a *Agent, in *lisp.Map, wait time.Duration) (*lisp.Map, string) {
	if !sh.has("before", name) {
		return in, ""
	}
	out := make(chan filtered, 1)
	if !sh.post(func() {
		cur := in
		envs := []*scriptEnv{}
		if a != nil {
			m := a.Snapshot().Meta
			envs = sh.envsFor(&m)
		} else if sh.env != nil {
			envs = append(envs, sh.env)
		}
		var regs []*scriptReg
		owner := map[*scriptReg]*scriptEnv{}
		for _, e := range envs {
			for _, r := range e.all("before", name) {
				regs = append(regs, r)
				owner[r] = e
			}
		}
		for _, r := range regs {
			if r.off {
				continue
			}
			v, err := sh.invoke(owner[r], r, budgetFilter, &scriptCall{}, cur)
			if err == nil {
				var next *lisp.Map
				var deny string
				next, deny, err = filterMerge(name, cur, v, r)
				if err == nil && deny != "" {
					sh.hookFailed(r, nil)
					out <- filtered{cur, deny}
					return
				}
				if err == nil {
					cur = next
				}
			}
			if err != nil {
				log.Printf("scripts: %v", err)
			}
			sh.hookFailed(r, err)
		}
		out <- filtered{cur, ""}
	}) {
		return in, ""
	}
	select {
	case f := <-out:
		return f.out, f.deny
	case <-time.After(wait):
		log.Printf("scripts: the :%s filter did not answer within %s, so it was skipped", name, wait)
		return in, ""
	}
}

func mapStr(m *lisp.Map, k string) string {
	v, _ := m.Get(lisp.Keyword(k))
	s, _ := v.(string)
	return s
}

func (sh *scriptHost) sessionArg(a *Agent) any {
	if a == nil {
		return nil
	}
	return scriptSession(sh.h, a, a.Snapshot())
}

func (sh *scriptHost) screenAsk(a *Agent, p *Pending) string {
	if !sh.has("before", "permission-request") {
		return ""
	}
	_, deny := sh.filter("permission-request", a, lisp.MapOf(
		lisp.Keyword("session"), sh.sessionArg(a), lisp.Keyword("tool"), p.Tool, lisp.Keyword("summary"), p.Summary,
		lisp.Keyword("input"), toLisp(p.Input)), scriptWait)
	return deny
}

func (sh *scriptHost) reportLine(a *Agent, line string) (string, bool) {
	if !sh.has("before", "report") {
		return line, true
	}
	out, deny := sh.filter("report", a, lisp.MapOf(lisp.Keyword("session"), sh.sessionArg(a), lisp.Keyword("text"), line), scriptWait)
	if deny != "" {
		return "", false
	}
	return mapStr(out, "text"), true
}

func (sh *scriptHost) notifyFilter(event string, a *Agent, title, body string) (string, string, bool) {
	if !sh.has("before", "notify") {
		return title, body, true
	}
	out, deny := sh.filter("notify", a, lisp.MapOf(lisp.Keyword("session"), sh.sessionArg(a), lisp.Keyword("event"), lisp.Keyword(event),
		lisp.Keyword("title"), title, lisp.Keyword("body"), body), scriptWait)
	if deny != "" {
		return "", "", false
	}
	return mapStr(out, "title"), mapStr(out, "body"), true
}

func (sh *scriptHost) rewrite(a *Agent, text, from string) string {
	if !sh.has("before", "send-message") {
		return text
	}
	who := "user"
	if from != "" {
		who = from
	}
	out, _ := sh.filter("send-message", a, lisp.MapOf(lisp.Keyword("session"), sh.sessionArg(a), lisp.Keyword("from"), lisp.Keyword(who),
		lisp.Keyword("text"), text), scriptWait)
	t := strings.TrimSpace(mapStr(out, "text"))
	if t == "" || strings.HasPrefix(t, "[switchboard]") {
		return text
	}
	return t
}

func (sh *scriptHost) prDraft(a *Agent, d prDraft) prDraft {
	if !sh.has("before", "pr-draft") {
		return d
	}
	out, _ := sh.filter("pr-draft", a, lisp.MapOf(lisp.Keyword("session"), sh.sessionArg(a), lisp.Keyword("title"), d.title,
		lisp.Keyword("body"), d.body, lisp.Keyword("commit"), d.commit), scriptWait)
	return prDraft{commit: mapStr(out, "commit"), title: mapStr(out, "title"), body: mapStr(out, "body")}
}

func (sh *scriptHost) finishCheck(a *Agent, step string, files []string) error {
	if !sh.has("before", "finish") {
		return nil
	}
	_, deny := sh.filter("finish", a, lisp.MapOf(lisp.Keyword("session"), sh.sessionArg(a), lisp.Keyword("step"), lisp.Keyword(step),
		lisp.Keyword("files"), toLisp(files)), scriptWait)
	if deny != "" {
		return fmt.Errorf("Your script stopped this: %s", deny)
	}
	return nil
}

func (sh *scriptHost) pickSprite(a *Agent, name string, pool []string) string {
	if a == nil || !sh.has("before", "pick-sprite") {
		return name
	}
	out, _ := sh.filter("pick-sprite", a, lisp.MapOf(lisp.Keyword("session"), sh.sessionArg(a), lisp.Keyword("sprite"), name,
		lisp.Keyword("sprites"), toLisp(pool)), filterUIWait)
	if s := mapStr(out, "sprite"); slices.Contains(pool, s) {
		return s
	}
	return name
}

func (sh *scriptHost) actNow(name string) error {
	if sh.call == nil || sh.call.dry {
		return errDry
	}
	return nil
}

var errDry = fmt.Errorf("dry run")

func (sh *scriptHost) installMore(env *scriptEnv) {
	in := env.in
	h := sh.h
	in.DefFn("sb/every", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/every", a, 2, 2); err != nil {
			return nil, err
		}
		d, err := scriptDuration("sb/every", a[0], everyMin, afterMax)
		if err != nil {
			return nil, err
		}
		return nil, sh.register(in, "every", d.String(), "", a[1])
	})
	in.DefFn("sb/after", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/after", a, 2, 2); err != nil {
			return nil, err
		}
		d, err := scriptDuration("sb/after", a[0], time.Second, afterMax)
		if err != nil {
			return nil, err
		}
		switch a[1].(type) {
		case *lisp.Fn, *lisp.Builtin:
		default:
			return nil, fmt.Errorf("sb/after takes a duration and a function")
		}
		if sh.dry() && sh.loading == nil {
			return nil, nil
		}
		sh.mu.Lock()
		if env.afters >= afterPending {
			sh.mu.Unlock()
			return nil, fmt.Errorf("%d sb/after timers are already waiting; the limit is %d", env.afters, afterPending)
		}
		env.afters++
		sh.mu.Unlock()
		r := &scriptReg{kind: "after", name: d.String(), fn: a[1], pos: in.CallPos()}
		time.AfterFunc(d, func() {
			sh.mu.Lock()
			env.afters--
			sh.mu.Unlock()
			sh.post(func() {
				if sh.env != env {
					return
				}
				_, _ = sh.invoke(env, r, budgetHandler, &scriptCall{canWait: true})
			})
		})
		return nil, nil
	})
	session := func(name string, a []any, n int) (*Agent, error) {
		if err := nargs(name, a, n, n); err != nil {
			return nil, err
		}
		ag, err := sh.agentArg(name, a[0])
		if err != nil {
			return nil, err
		}
		return ag, nil
	}
	in.DefFn("sb/stop!", func(in *lisp.Interp, a []any) (any, error) {
		ag, err := session("sb/stop!", a, 1)
		if err != nil || sh.actNow("stop") != nil {
			return nil, err
		}
		if err := reachable(ag); err != nil {
			return nil, err
		}
		by := strings.TrimPrefix(scriptOrigin(sh.call.file), "script:")
		go func() {
			ag.Stop()
			h.report(ag, "was stopped by the user's script "+by)
		}()
		return nil, nil
	})
	in.DefFn("sb/interrupt!", func(in *lisp.Interp, a []any) (any, error) {
		ag, err := session("sb/interrupt!", a, 1)
		if err != nil || sh.actNow("interrupt") != nil {
			return nil, err
		}
		by := strings.TrimPrefix(scriptOrigin(sh.call.file), "script:")
		go func() {
			ag.Interrupt()
			h.report(ag, "was interrupted by the user's script "+by)
		}()
		return nil, nil
	})
	in.DefFn("sb/rename!", func(in *lisp.Interp, a []any) (any, error) {
		ag, err := session("sb/rename!", a, 2)
		if err != nil {
			return nil, err
		}
		title := clip(oneLine(strings.TrimSpace(lisp.Str(a[1]))), 120)
		if title == "" {
			return nil, fmt.Errorf("sb/rename! needs a title")
		}
		if sh.actNow("rename") != nil {
			return nil, nil
		}
		by := strings.TrimPrefix(scriptOrigin(sh.call.file), "script:")
		go func() {
			h.Rename(ag, title)
			h.report(ag, "was renamed by the user's script "+by)
		}()
		return nil, nil
	})
	in.DefFn("sb/archive!", func(in *lisp.Interp, a []any) (any, error) {
		ag, err := session("sb/archive!", a, 1)
		if err != nil {
			return nil, err
		}
		if st := ag.Snapshot().State; st != Ended && !ag.reflecting() {
			return nil, fmt.Errorf("sb/archive! needs an ended session; stop it first")
		}
		if sh.actNow("archive") != nil {
			return nil, nil
		}
		by := strings.TrimPrefix(scriptOrigin(sh.call.file), "script:")
		go func() {
			h.report(ag, "was archived by the user's script "+by)
			h.Archive(ag)
		}()
		return nil, nil
	})
	in.DefFn("sb/set-goal-done!", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/set-goal-done!", a, 1, 2); err != nil {
			return nil, err
		}
		goal := lisp.Str(a[0])
		done := len(a) == 1 || lisp.Truthy(a[1])
		if len(h.goalSessions(goal)) == 0 {
			return nil, fmt.Errorf("sb/set-goal-done!: no goal named %q", goal)
		}
		if sh.actNow("goal") != nil {
			return nil, nil
		}
		go h.SetGoalDone(goal, done, false)
		return nil, nil
	})
	in.DefFn("sb/tell-dispatcher!", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/tell-dispatcher!", a, 1, 1); err != nil {
			return nil, err
		}
		text := strings.TrimSpace(lisp.Str(a[0]))
		if text == "" || len(text) > 20000 {
			return nil, fmt.Errorf("sb/tell-dispatcher! needs text of at most 20000 bytes")
		}
		if sh.actNow("tell") != nil {
			return nil, nil
		}
		sh.mu.Lock()
		ok := allowRate(&sh.sends, 10, time.Minute)
		sh.mu.Unlock()
		if !ok {
			return nil, fmt.Errorf("sb/tell-dispatcher! shares the limit of 10 messages a minute with sb/send!")
		}
		origin := scriptOrigin(sh.call.file)
		go h.Dispatcher.SendFrom(fmt.Sprintf("From the user's script %s: %s", strings.TrimPrefix(origin, "script:"), text), origin)
		return nil, nil
	})
	in.DefFn("sb/set-theme!", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/set-theme!", a, 1, 1); err != nil {
			return nil, err
		}
		name := lisp.Str(a[0])
		if !slices.Contains(themeNames(h.Settings()), name) {
			return nil, fmt.Errorf("sb/set-theme!: no theme named %q; the themes are %s", name, strings.Join(themeNames(h.Settings()), ", "))
		}
		if sh.actNow("theme") != nil || h.Settings().Theme == name {
			return nil, nil
		}
		go h.UpdateSettings(func(s *Settings) { s.Theme = name })
		return nil, nil
	})
	in.DefFn("sb/use-ui!", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/use-ui!", a, 1, 1); err != nil {
			return nil, err
		}
		name := lisp.Str(a[0])
		if strings.EqualFold(name, uiscript.DefaultName) {
			name = ""
		} else if _, ok := h.Settings().Interfaces[name]; !ok {
			return nil, fmt.Errorf("sb/use-ui!: no interface named %q", name)
		}
		if sh.actNow("ui") != nil || h.Settings().Interface == name {
			return nil, nil
		}
		go h.UseUI(func(s *Settings) { s.Interface = name })
		return nil, nil
	})
	in.DefFn("sb/widget!", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/widget!", a, 1, 1); err != nil {
			return nil, err
		}
		g, err := toGo(a[0])
		if err != nil {
			return nil, err
		}
		args, ok := g.(map[string]any)
		if !ok {
			return nil, fmt.Errorf("sb/widget! takes a map, the same as show_widget")
		}
		if sh.actNow("widget") != nil {
			return nil, nil
		}
		sh.mu.Lock()
		ok = allowRate(&sh.notes, 6, time.Minute)
		sh.mu.Unlock()
		if !ok {
			return nil, fmt.Errorf("sb/widget! shares the limit of 6 a minute with sb/notify!")
		}
		go func() {
			if _, err := h.Dispatcher.ShowWidget(args); err != nil {
				log.Printf("scripts: sb/widget!: %v", err)
				if v := h.mainView(); v != nil {
					v.s.Update(func() { v.toast("Your script's widget did not show: " + err.Error()) })
				}
			}
		}()
		return nil, nil
	})
}

func (sh *scriptHost) eval(src string, v *View, target *Agent) (string, bool) {
	if sh == nil || sh.work == nil {
		return "Scripts are off. Press Reload to turn them on.", false
	}
	type result struct {
		text string
		ok   bool
	}
	out, ok := scriptWaitFor(sh, func() result {
		env := sh.env
		if env == nil {
			env = &scriptEnv{in: lisp.New()}
			sh.install(env)
			sh.env = env
		}
		sh.call = &scriptCall{gesture: true, view: v, target: target, file: "eval"}
		defer func() { sh.call = nil }()
		env.in.MaxSteps, env.in.MaxTime = budgetHandler.steps, budgetHandler.time
		res, err := env.in.EvalString("line", src)
		if err != nil {
			return result{err.Error(), false}
		}
		return result{clip(lisp.Pr(res), 4000), true}
	})
	if !ok {
		return "Scripts are busy. Try again in a moment.", false
	}
	return out.text, out.ok
}
