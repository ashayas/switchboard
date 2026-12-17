package main

import (
	"encoding/json"
	"fmt"
	"slices"
	"strings"
	"time"

	"switchboard/lisp"
	"switchboard/uiscript"
)

const (
	scriptSlotType = "sb.script"
	slotWait       = 150 * time.Millisecond
)

var budgetSlot = scriptBudget{200_000, 50 * time.Millisecond}

func scriptWaitIn[T any](sh *scriptHost, d time.Duration, f func() T) (T, bool) {
	out := make(chan T, 1)
	var zero T
	if !sh.post(func() { out <- f() }) {
		return zero, false
	}
	select {
	case v := <-out:
		return v, true
	case <-time.After(d):
		return zero, false
	}
}

func (sh *scriptHost) installSlots(env *scriptEnv) {
	env.in.DefFn("sb/defslot", func(in *lisp.Interp, a []any) (any, error) {
		if err := nargs("sb/defslot", a, 2, 2); err != nil {
			return nil, err
		}
		name, err := keywordArg("sb/defslot", a[0])
		if err != nil {
			return nil, err
		}
		if _, ok := uiSlotNames[name]; !ok {
			return nil, fmt.Errorf("sb/defslot has no slot :%s; the slots are :header, :board, :tile, :railRow and :empty", name)
		}
		return nil, sh.register(in, "slot", name, "", a[1])
	})
}

func (sh *scriptHost) slotNames() []string {
	var out []string
	for _, it := range sh.menu() {
		if it.kind == "slot" {
			out = append(out, it.name)
		}
	}
	slices.Sort(out)
	return out
}

type slotOut struct {
	node *uiscript.Node
	err  error
}

func (sh *scriptHost) slotNode(slot string, data map[string]any, session any) (*uiscript.Node, error) {
	key := slot
	if row, ok := session.(map[string]any); ok {
		key += "|" + fmt.Sprint(row["id"])
	}
	res, ok := scriptWaitIn(sh, slotWait, func() slotOut {
		return sh.renderSlot(sh.env, slot, data, session, false)
	})
	sh.mu.Lock()
	defer sh.mu.Unlock()
	if !ok {
		if n := sh.slotCache[key]; n != nil {
			return n, nil
		}
		return nil, fmt.Errorf("the script for this slot did not answer within %s", slotWait)
	}
	if res.node != nil {
		if sh.slotCache == nil {
			sh.slotCache = map[string]*uiscript.Node{}
		}
		sh.slotCache[key] = res.node
	}
	return res.node, res.err
}

func (sh *scriptHost) renderSlot(env *scriptEnv, slot string, data map[string]any, session any, dry bool) slotOut {
	r := env.find("slot", slot)
	if r == nil {
		return slotOut{err: fmt.Errorf("no script draws the %s", uiSlotNames[slot])}
	}
	args := []any{toLisp(data)}
	if uiscript.SessionSlots[slot] {
		args = append(args, toLisp(session))
	}
	v, err := sh.invoke(env, r, budgetSlot, &scriptCall{dry: dry}, args...)
	if !dry {
		sh.hookFailed(r, err)
	}
	if err != nil {
		return slotOut{err: err}
	}
	g, err := hiccup(v)
	if err != nil {
		return slotOut{err: fmt.Errorf("slot :%s at %s: %v", slot, r.where(), err)}
	}
	raw, err := json.Marshal(g)
	if err != nil {
		return slotOut{err: err}
	}
	n, errs := uiscript.ParseNode(slot, raw)
	if len(errs) > 0 {
		return slotOut{err: fmt.Errorf("slot :%s at %s: %s", slot, r.where(), strings.Join(errs, "; "))}
	}
	return slotOut{node: n}
}

func camel(s string) string {
	parts := strings.Split(s, "-")
	for i := 1; i < len(parts); i++ {
		if parts[i] != "" {
			parts[i] = strings.ToUpper(parts[i][:1]) + parts[i][1:]
		}
	}
	return strings.Join(parts, "")
}

func hiccup(v any) (map[string]any, error) {
	switch x := v.(type) {
	case string:
		return map[string]any{"type": "label", "text": x}, nil
	case lisp.Vector:
		if len(x) == 0 {
			return nil, fmt.Errorf("an empty vector is not a node")
		}
		kw, ok := x[0].(lisp.Keyword)
		if !ok {
			return nil, fmt.Errorf("a node starts with a keyword such as :vstack, not %s", lisp.Pr(x[0]))
		}
		node := map[string]any{"type": string(kw)}
		rest := x[1:]
		if len(rest) > 0 {
			if props, ok := rest[0].(*lisp.Map); ok {
				if err := hiccupProps(node, props); err != nil {
					return nil, err
				}
				rest = rest[1:]
			}
		}
		var kids []any
		text := uiscript.TextTypes[string(kw)]
		var add func(items []any) error
		add = func(items []any) error {
			for _, it := range items {
				switch k := it.(type) {
				case nil:
				case *lisp.List:
					if err := add(k.Items); err != nil {
						return err
					}
				case lisp.Vector:
					if len(k) == 0 {
						continue
					}
					if len(k) > 0 {
						if _, isNode := k[0].(lisp.Keyword); !isNode {
							if err := add(k); err != nil {
								return err
							}
							continue
						}
					}
					child, err := hiccup(k)
					if err != nil {
						return err
					}
					kids = append(kids, child)
				case string, int64, float64, lisp.Keyword, bool:
					s := lisp.Str(scriptName(k))
					if _, has := node["text"]; text && !has {
						node["text"] = s
						continue
					}
					kids = append(kids, map[string]any{"type": "label", "text": s})
				default:
					return fmt.Errorf("a %s cannot be a child node", lisp.TypeName(it))
				}
			}
			return nil
		}
		if err := add(rest); err != nil {
			return nil, err
		}
		if len(kids) > 0 {
			node["kids"] = kids
		}
		return node, nil
	}
	return nil, fmt.Errorf("a slot returns a node such as [:vstack {} ...], not a %s", lisp.TypeName(v))
}

func hiccupProps(node map[string]any, props *lisp.Map) error {
	out := map[string]any{}
	for _, k := range props.Keys() {
		name := camel(lisp.Str(scriptName(k)))
		val, _ := props.Get(k)
		switch name {
		case "onClick":
			m, ok := val.(*lisp.Map)
			if !ok {
				return fmt.Errorf(":on-click takes {:action :name ...}")
			}
			act := map[string]any{}
			for _, ak := range m.Keys() {
				av, _ := m.Get(ak)
				s := lisp.Str(scriptName(av))
				if lisp.Str(scriptName(ak)) == "action" {
					s = strings.ReplaceAll(s, "-", "_")
				}
				act[lisp.Str(scriptName(ak))] = s
			}
			node["onClick"] = act
		case "text", "if", "each", "as":
			node[name] = lisp.Str(scriptName(val))
		default:
			g, err := toGo(val)
			if err != nil {
				return fmt.Errorf("prop :%s: %v", lisp.Str(scriptName(k)), err)
			}
			out[name] = g
		}
	}
	if len(out) > 0 {
		node["props"] = out
	}
	return nil
}

const scriptUIName = "scripts"

func (v *View) overlayScriptSlots(m *uiMount, names []string) {
	if len(names) == 0 || m.err != "" {
		return
	}
	slots := map[string]*uiscript.Node{}
	for k, n := range m.slots {
		slots[k] = n
	}
	for _, s := range names {
		slots[s] = &uiscript.Node{Type: scriptSlotType, Text: s}
	}
	m.slots, m.tick = slots, true
}
