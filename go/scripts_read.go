package main

import (
	"fmt"
	"path"
	"strings"
	"time"

	"switchboard/lisp"
)

func (sh *scriptHost) installRead(env *scriptEnv) {
	in := env.in
	h := sh.h
	none := func(name string, a []any) error { return nargs(name, a, 0, 0) }
	in.DefFn("sb/hosts", func(in *lisp.Interp, a []any) (any, error) {
		if err := none("sb/hosts", a); err != nil {
			return nil, err
		}
		out := lisp.Vector{lisp.MapOf(lisp.Keyword("name"), hostLabel(""), lisp.Keyword("here"), true, lisp.Keyword("state"), lisp.Keyword("connected"),
			lisp.Keyword("placeable"), true, lisp.Keyword("cap"), int64(h.Settings().SessionCap))}
		for _, c := range h.Settings().Hosts {
			out = append(out, lisp.MapOf(lisp.Keyword("name"), c.Name, lisp.Keyword("here"), false, lisp.Keyword("kind"), c.Kind,
				lisp.Keyword("state"), lisp.Keyword(strings.ToLower(hostState(c.Name).String())), lisp.Keyword("placeable"), c.Placeable,
				lisp.Keyword("cap"), int64(c.Cap)))
		}
		return out, nil
	})
	in.DefFn("sb/operators", func(in *lisp.Interp, a []any) (any, error) {
		if err := none("sb/operators", a); err != nil {
			return nil, err
		}
		out := lisp.Vector{}
		for _, o := range h.Settings().Operators {
			out = append(out, lisp.MapOf(lisp.Keyword("name"), o.Name, lisp.Keyword("specialty"), o.Specialty, lisp.Keyword("agency"), o.Agency,
				lisp.Keyword("auto-pick"), o.AutoPick, lisp.Keyword("agent"), providerName(o.Provider), lisp.Keyword("model"), o.Model,
				lisp.Keyword("host"), o.Host, lisp.Keyword("account"), o.Account))
		}
		return out, nil
	})
	limits := func() lisp.Vector {
		all := h.Limits()
		now := clock()
		out := lisp.Vector{}
		for _, k := range limitKeys(all) {
			l, ok := all[k]
			if !ok || (!l.HasFive && !l.HasWeek) {
				continue
			}
			m := lisp.MapOf(lisp.Keyword("agent"), limitProvider(k), lisp.Keyword("account"), limitName(k))
			if l.HasFive {
				m = m.Assoc(lisp.Keyword("five"), l.Five).Assoc(lisp.Keyword("five-resets"), uiResets(l.FiveResets, now))
			}
			if l.HasWeek {
				m = m.Assoc(lisp.Keyword("week"), l.Week).Assoc(lisp.Keyword("week-resets"), uiResets(l.WeekResets, now))
			}
			out = append(out, m)
		}
		return out
	}
	in.DefFn("sb/limits", func(in *lisp.Interp, a []any) (any, error) {
		if err := none("sb/limits", a); err != nil {
			return nil, err
		}
		return limits(), nil
	})
	in.DefFn("sb/limit", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/limit", a, 1, 2); err != nil {
			return nil, err
		}
		agent, account := strings.ToLower(lisp.Str(scriptName(a[0]))), ""
		if len(a) == 2 {
			account = lisp.Str(a[1])
		}
		for _, l := range limits() {
			m := l.(*lisp.Map)
			if strings.ToLower(mapStr(m, "agent")) != agent {
				continue
			}
			if name := mapStr(m, "account"); account == "" || strings.EqualFold(name, account) {
				return m, nil
			}
		}
		return lisp.MapOf(lisp.Keyword("agent"), agent, lisp.Keyword("account"), account, lisp.Keyword("five"), 0.0, lisp.Keyword("week"), 0.0, lisp.Keyword("unknown"), true), nil
	})
	in.DefFn("sb/load", func(in *lisp.Interp, a []any) (any, error) {
		if err := none("sb/load", a); err != nil {
			return nil, err
		}
		l := uiLoadSample(clock())
		return lisp.MapOf(lisp.Keyword("overloaded"), l.Overloaded(), lisp.Keyword("load"), l.Load1, lisp.Keyword("cores"), int64(l.Cores),
			lisp.Keyword("free-memory"), int64(l.MemFree)), nil
	})
	in.DefFn("sb/totals", func(in *lisp.Interp, a []any) (any, error) {
		if err := none("sb/totals", a); err != nil {
			return nil, err
		}
		count := map[string]int64{}
		var spent spend
		for _, ag := range h.Agents() {
			s := ag.Snapshot()
			count[groupOf(s.State)]++
			spent.add(s)
		}
		return lisp.MapOf(lisp.Keyword("need"), count["need"], lisp.Keyword("work"), count["work"], lisp.Keyword("done"), count["done"],
			lisp.Keyword("sessions"), int64(len(h.Agents())), lisp.Keyword("archived"), int64(len(h.Archived())), lisp.Keyword("spent"), spent.known), nil
	})
	in.DefFn("sb/view", func(in *lisp.Interp, a []any) (any, error) {
		if err := none("sb/view", a); err != nil {
			return nil, err
		}
		v := sh.actView()
		if v == nil || v.s == nil || sh.dry() {
			return nil, nil
		}
		got := make(chan *lisp.Map, 1)
		v.s.Update(func() {
			sel := ""
			if t := v.target(); t != nil && t != h.Dispatcher {
				sel = t.Meta.ID
			}
			open := ""
			if v.focus != nil && v.focus.a != h.Dispatcher {
				open = v.focus.a.Meta.ID
			}
			got <- lisp.MapOf(lisp.Keyword("columns"), int64(v.cols), lisp.Keyword("goal"), v.goal, lisp.Keyword("project"), v.project,
				lisp.Keyword("host"), v.hostOnly, lisp.Keyword("selected"), sel, lisp.Keyword("open"), open)
		})
		select {
		case m := <-got:
			return m, nil
		case <-time.After(300 * time.Millisecond):
			return nil, nil
		}
	})
	in.DefFn("sb/goal-spend", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/goal-spend", a, 1, 1); err != nil {
			return nil, err
		}
		name := lisp.Str(a[0])
		if m, ok := a[0].(*lisp.Map); ok {
			name = mapStr(m, "name")
		}
		total := 0.0
		for _, ag := range append(h.Agents(), h.Archived()...) {
			if s := ag.Snapshot(); s.Meta.Goal == name {
				total += s.Cost
			}
		}
		return total, nil
	})
	in.DefFn("sb/usd", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/usd", a, 1, 1); err != nil {
			return nil, err
		}
		f, ok := a[0].(float64)
		if n, isInt := a[0].(int64); isInt {
			f, ok = float64(n), true
		}
		if !ok {
			return nil, fmt.Errorf("sb/usd needs a number")
		}
		return fmt.Sprintf("$%.2f", f), nil
	})
	in.DefFn("sb/hour", func(in *lisp.Interp, a []any) (any, error) {
		if err := none("sb/hour", a); err != nil {
			return nil, err
		}
		return int64(clock().Hour()), nil
	})
	in.DefFn("sb/basename", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/basename", a, 1, 1); err != nil {
			return nil, err
		}
		return path.Base(strings.ReplaceAll(lisp.Str(a[0]), "\\", "/")), nil
	})
}

func phaseOf(s Snapshot) string {
	switch {
	case s.State == NeedsYou:
		return "you"
	case s.State != Working && s.State != Starting:
		return ""
	case s.Station == "":
		return "think"
	}
	return strings.ToLower(s.Station)
}
