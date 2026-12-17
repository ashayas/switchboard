package lisp

import (
	"errors"
	"fmt"
	"sort"
	"strings"
	"time"
)

const maxDepth = 800

type env struct {
	vars   map[string]any
	parent *env
}

func (e *env) lookup(name string) (any, bool) {
	for ; e != nil; e = e.parent {
		if v, ok := e.vars[name]; ok {
			return v, true
		}
	}
	return nil, false
}

func (e *env) set(name string, v any) { e.vars[name] = v }

func newEnv(parent *env) *env { return &env{vars: map[string]any{}, parent: parent} }

type Interp struct {
	globals  map[string]any
	builtins map[string]bool
	MaxSteps int
	MaxTime  time.Duration
	steps    int
	deadline time.Time
	depth    int
	running  bool
	callPos  Pos
	Host     any
}

type BudgetError struct{ Msg string }

func (e *BudgetError) Error() string { return e.Msg }

type recurSig struct{ args []any }

func New() *Interp {
	in := &Interp{globals: map[string]any{}, builtins: map[string]bool{}}
	installCore(in)
	return in
}

func (in *Interp) Def(name string, v any) {
	in.globals[name] = v
	in.builtins[name] = true
}

func (in *Interp) DefFn(name string, f func(in *Interp, args []any) (any, error)) {
	in.Def(name, &Builtin{Name: name, F: f})
}

func (in *Interp) Global(name string) (any, bool) {
	v, ok := in.globals[name]
	return v, ok
}

func (in *Interp) CallPos() Pos { return in.callPos }

func (in *Interp) Steps() int { return in.steps }

func (in *Interp) enter() func() {
	if in.running {
		return func() {}
	}
	in.running = true
	in.steps, in.depth = 0, 0
	in.deadline = time.Time{}
	if in.MaxTime > 0 {
		in.deadline = time.Now().Add(in.MaxTime)
	}
	return func() { in.running = false }
}

func (in *Interp) Load(file, src string) error {
	forms, err := Read(file, src)
	if err != nil {
		return err
	}
	done := in.enter()
	defer done()
	for _, f := range forms {
		if _, err := in.val(f, nil); err != nil {
			return err
		}
	}
	return nil
}

func (in *Interp) EvalString(file, src string) (any, error) {
	forms, err := Read(file, src)
	if err != nil {
		return nil, err
	}
	done := in.enter()
	defer done()
	var out any
	for _, f := range forms {
		if out, err = in.val(f, nil); err != nil {
			return nil, err
		}
	}
	return out, nil
}

func (in *Interp) Apply(f any, args ...any) (any, error) {
	done := in.enter()
	defer done()
	return in.applyAt(f, args, in.callPos)
}

func (in *Interp) tick() error {
	in.steps++
	if in.MaxSteps > 0 && in.steps > in.MaxSteps {
		return &BudgetError{fmt.Sprintf("stopped after %d steps, the limit for this call", in.MaxSteps)}
	}
	if in.steps&127 == 0 && !in.deadline.IsZero() && time.Now().After(in.deadline) {
		return &BudgetError{fmt.Sprintf("stopped after running longer than %s, the limit for this call", in.MaxTime)}
	}
	return nil
}

func (in *Interp) Charge(n int) error {
	in.steps += n
	return in.tick()
}

func errAt(p Pos, err error) error {
	var le *Error
	if errors.As(err, &le) {
		if le.Pos == (Pos{}) {
			le.Pos = p
		}
		return err
	}
	var be *BudgetError
	if errors.As(err, &be) {
		return &Error{Msg: be.Msg, Pos: p}
	}
	return &Error{Msg: err.Error(), Pos: p}
}

func isBudget(err error) bool {
	var be *BudgetError
	if errors.As(err, &be) {
		return true
	}
	var le *Error
	return errors.As(err, &le) && strings.HasPrefix(le.Msg, "stopped after")
}

func (in *Interp) val(f any, e *env) (any, error) {
	v, err := in.eval(f, e)
	if err != nil {
		return nil, err
	}
	if _, ok := v.(*recurSig); ok {
		return nil, &Error{Msg: "recur must be in tail position", Pos: posOf(f)}
	}
	return v, nil
}

func posOf(f any) Pos {
	switch x := f.(type) {
	case *List:
		return x.Pos
	case Symbol:
		return x.Pos
	case *mapLit:
		return x.pos
	case *setLit:
		return x.pos
	}
	return Pos{}
}

func (in *Interp) eval(f any, e *env) (any, error) {
	if err := in.tick(); err != nil {
		return nil, errAt(posOf(f), err)
	}
	switch x := f.(type) {
	case Symbol:
		return in.resolve(x, e)
	case *List:
		return in.evalList(x, e)
	case Vector:
		out := make(Vector, len(x))
		for i, it := range x {
			v, err := in.val(it, e)
			if err != nil {
				return nil, err
			}
			out[i] = v
		}
		return out, nil
	case *mapLit:
		m := NewMap()
		for i := 0; i < len(x.items); i += 2 {
			k, err := in.val(x.items[i], e)
			if err != nil {
				return nil, err
			}
			v, err := in.val(x.items[i+1], e)
			if err != nil {
				return nil, err
			}
			m.set(k, v)
		}
		return m, nil
	case *setLit:
		s := NewSet()
		for _, it := range x.items {
			v, err := in.val(it, e)
			if err != nil {
				return nil, err
			}
			s.add(v)
		}
		return s, nil
	}
	return f, nil
}

func (in *Interp) resolve(s Symbol, e *env) (any, error) {
	if v, ok := e.lookup(s.Name); ok {
		return v, nil
	}
	if v, ok := in.globals[s.Name]; ok {
		return v, nil
	}
	if _, ok := specials[s.Name]; ok {
		return nil, &Error{Msg: s.Name + " is a special form and cannot be used as a value", Pos: s.Pos}
	}
	return nil, &Error{Msg: "unable to resolve symbol " + s.Name, Pos: s.Pos}
}

type special func(in *Interp, l *List, e *env) (any, error)

var specials map[string]special

func init() {
	specials = map[string]special{
		"quote": sfQuote, "if": sfIf, "if-not": sfIfNot, "do": sfDo, "let": sfLet, "let*": sfLet, "fn": sfFn, "fn*": sfFn,
		"def": sfDef, "defn": sfDefn, "defn-": sfDefn, "when": sfWhen, "when-not": sfWhenNot, "cond": sfCond,
		"and": sfAnd, "or": sfOr, "if-let": sfIfLet, "when-let": sfWhenLet, "if-some": sfIfSome, "when-some": sfWhenSome,
		"->": sfThreadFirst, "->>": sfThreadLast, "cond->": sfCondThread, "cond->>": sfCondThread, "some->": sfSomeThread, "some->>": sfSomeThread,
		"case": sfCase, "doseq": sfDoseq, "dotimes": sfDotimes, "for": sfFor, "loop": sfLoop, "recur": sfRecur,
		"comment": sfComment, "try": sfTry,
	}
}

func (in *Interp) evalList(l *List, e *env) (any, error) {
	if len(l.Items) == 0 {
		return &List{}, nil
	}
	if s, ok := l.Items[0].(Symbol); ok {
		if sf, ok := specials[s.Name]; ok {
			if _, shadow := e.lookup(s.Name); !shadow {
				return sf(in, l, e)
			}
		}
	}
	head, err := in.val(l.Items[0], e)
	if err != nil {
		return nil, err
	}
	args := make([]any, len(l.Items)-1)
	for i, a := range l.Items[1:] {
		if args[i], err = in.val(a, e); err != nil {
			return nil, err
		}
	}
	return in.applyAt(head, args, l.Pos)
}

func (in *Interp) applyAt(f any, args []any, p Pos) (any, error) {
	in.depth++
	defer func() { in.depth-- }()
	if in.depth > maxDepth {
		return nil, &Error{Msg: fmt.Sprintf("calls nested deeper than %d", maxDepth), Pos: p}
	}
	switch fn := f.(type) {
	case *Fn:
		v, err := in.callFn(fn, args)
		if err != nil {
			var le *Error
			if errors.As(err, &le) && len(le.Trace) < 20 && p != (Pos{}) {
				le.Trace = append(le.Trace, p)
			}
			return nil, errAt(p, err)
		}
		return v, nil
	case *Builtin:
		saved := in.callPos
		in.callPos = p
		v, err := fn.F(in, args)
		in.callPos = saved
		if err != nil {
			return nil, errAt(p, err)
		}
		return v, nil
	case Keyword:
		if len(args) < 1 || len(args) > 2 {
			return nil, &Error{Msg: fmt.Sprintf("a keyword takes 1 or 2 arguments, got %d", len(args)), Pos: p}
		}
		v, ok := get(args[0], fn)
		if !ok && len(args) == 2 {
			return args[1], nil
		}
		return v, nil
	case *Map:
		if len(args) < 1 || len(args) > 2 {
			return nil, &Error{Msg: fmt.Sprintf("a map takes 1 or 2 arguments, got %d", len(args)), Pos: p}
		}
		v, ok := fn.Get(args[0])
		if !ok && len(args) == 2 {
			return args[1], nil
		}
		return v, nil
	case *Set:
		if len(args) != 1 {
			return nil, &Error{Msg: "a set takes 1 argument", Pos: p}
		}
		if fn.Has(args[0]) {
			return args[0], nil
		}
		return nil, nil
	case Vector:
		if len(args) != 1 {
			return nil, &Error{Msg: "a vector takes 1 argument", Pos: p}
		}
		i, ok := args[0].(int64)
		if !ok || i < 0 || int(i) >= len(fn) {
			return nil, &Error{Msg: fmt.Sprintf("index %s is out of range for a vector of %d", Pr(args[0]), len(fn)), Pos: p}
		}
		return fn[i], nil
	}
	return nil, &Error{Msg: fmt.Sprintf("a %s cannot be called", TypeName(f)), Pos: p}
}

func (in *Interp) callFn(fn *Fn, args []any) (any, error) {
	for {
		ar, err := fn.pick(len(args))
		if err != nil {
			return nil, &Error{Msg: err.Error(), Pos: fn.Pos}
		}
		e := newEnv(fn.env)
		if fn.Name != "" {
			e.set(fn.Name, fn)
		}
		for i, p := range ar.params {
			if err := in.bind(p, args[i], e); err != nil {
				return nil, err
			}
		}
		if ar.rest != nil {
			var rest any
			if len(args) > len(ar.params) {
				rest = &List{Items: append([]any(nil), args[len(ar.params):]...)}
			}
			if err := in.bind(ar.rest, rest, e); err != nil {
				return nil, err
			}
		}
		v, err := in.body(ar.body, e)
		if err != nil {
			return nil, err
		}
		r, ok := v.(*recurSig)
		if !ok {
			return v, nil
		}
		args = r.args
		if ar.rest != nil {
			if len(args) != len(ar.params)+1 {
				return nil, &Error{Msg: fmt.Sprintf("recur takes %d arguments here, got %d", len(ar.params)+1, len(args)), Pos: fn.Pos}
			}
			rest, _ := seqItems(args[len(args)-1])
			args = append(args[:len(args)-1:len(args)-1], rest...)
		} else if len(args) != len(ar.params) {
			return nil, &Error{Msg: fmt.Sprintf("recur takes %d arguments here, got %d", len(ar.params), len(args)), Pos: fn.Pos}
		}
	}
}

func (fn *Fn) pick(n int) (*arity, error) {
	for i := range fn.arities {
		a := &fn.arities[i]
		if a.rest == nil && len(a.params) == n {
			return a, nil
		}
	}
	for i := range fn.arities {
		a := &fn.arities[i]
		if a.rest != nil && n >= len(a.params) {
			return a, nil
		}
	}
	name := fn.Name
	if name == "" {
		name = "fn"
	}
	return nil, fmt.Errorf("%s called with %d arguments, which it does not take", name, n)
}

func (in *Interp) body(forms []any, e *env) (any, error) {
	var v any
	for i, f := range forms {
		var err error
		if i == len(forms)-1 {
			v, err = in.eval(f, e)
		} else {
			v, err = in.val(f, e)
		}
		if err != nil {
			return nil, err
		}
	}
	return v, nil
}

func (in *Interp) bind(p any, v any, e *env) error {
	switch x := p.(type) {
	case Symbol:
		if strings.Contains(x.Name, "/") && x.Name != "/" {
			return &Error{Msg: "cannot bind a qualified name " + x.Name, Pos: x.Pos}
		}
		e.set(x.Name, v)
		return nil
	case Vector:
		items, ok := seqItems(v)
		if !ok {
			return fmt.Errorf("cannot destructure a %s as a sequence", TypeName(v))
		}
		for i := 0; i < len(x); i++ {
			if s, ok := x[i].(Symbol); ok && s.Name == "&" {
				if i+1 >= len(x) {
					return &Error{Msg: "& needs a name after it", Pos: s.Pos}
				}
				var rest any
				if i < len(items) {
					rest = &List{Items: append([]any(nil), items[i:]...)}
				}
				if err := in.bind(x[i+1], rest, e); err != nil {
					return err
				}
				i++
				continue
			}
			if k, ok := x[i].(Keyword); ok && k == "as" {
				if i+1 >= len(x) {
					return fmt.Errorf(":as needs a name after it")
				}
				if err := in.bind(x[i+1], v, e); err != nil {
					return err
				}
				i++
				continue
			}
			var item any
			if i < len(items) {
				item = items[i]
			}
			if err := in.bind(x[i], item, e); err != nil {
				return err
			}
		}
		return nil
	case *mapLit:
		return in.bindMap(x, v, e)
	}
	return fmt.Errorf("cannot bind to a %s", TypeName(p))
}

func (in *Interp) bindMap(x *mapLit, v any, e *env) error {
	if v != nil {
		if _, ok := v.(*Map); !ok {
			return &Error{Msg: fmt.Sprintf("cannot destructure a %s as a map", TypeName(v)), Pos: x.pos}
		}
	}
	defaults := map[string]any{}
	for i := 0; i < len(x.items); i += 2 {
		if k, ok := x.items[i].(Keyword); ok && k == "or" {
			d, ok := x.items[i+1].(*mapLit)
			if !ok {
				return &Error{Msg: ":or takes a map", Pos: x.pos}
			}
			for j := 0; j < len(d.items); j += 2 {
				s, ok := d.items[j].(Symbol)
				if !ok {
					return &Error{Msg: ":or keys must be names", Pos: x.pos}
				}
				dv, err := in.val(d.items[j+1], e)
				if err != nil {
					return err
				}
				defaults[s.Name] = dv
			}
		}
	}
	lookup := func(name string, key any) any {
		got, ok := get(v, key)
		if !ok {
			return defaults[name]
		}
		return got
	}
	for i := 0; i < len(x.items); i += 2 {
		k, val := x.items[i], x.items[i+1]
		if kw, ok := k.(Keyword); ok {
			switch kw {
			case "or":
				continue
			case "as":
				if err := in.bind(val, v, e); err != nil {
					return err
				}
				continue
			case "keys", "strs":
				names, ok := val.(Vector)
				if !ok {
					return &Error{Msg: ":" + string(kw) + " takes a vector of names", Pos: x.pos}
				}
				for _, n := range names {
					s, ok := n.(Symbol)
					if !ok {
						return &Error{Msg: ":" + string(kw) + " takes a vector of names", Pos: x.pos}
					}
					var key any = Keyword(s.Name)
					if kw == "strs" {
						key = s.Name
					}
					e.set(s.Name, lookup(s.Name, key))
				}
				continue
			}
			return &Error{Msg: fmt.Sprintf("unknown destructuring option :%s", kw), Pos: x.pos}
		}
		key := quoteData(val)
		name := ""
		if s, ok := k.(Symbol); ok {
			name = s.Name
		}
		if err := in.bind(k, lookup(name, key), e); err != nil {
			return err
		}
	}
	return nil
}

func quoteData(f any) any {
	switch x := f.(type) {
	case *mapLit:
		m := NewMap()
		for i := 0; i < len(x.items); i += 2 {
			m.set(quoteData(x.items[i]), quoteData(x.items[i+1]))
		}
		return m
	case *setLit:
		s := NewSet()
		for _, it := range x.items {
			s.add(quoteData(it))
		}
		return s
	case Vector:
		out := make(Vector, len(x))
		for i, it := range x {
			out[i] = quoteData(it)
		}
		return out
	case *List:
		out := make([]any, len(x.Items))
		for i, it := range x.Items {
			out[i] = quoteData(it)
		}
		return &List{Items: out, Pos: x.Pos}
	}
	return f
}

func need(l *List, min int, shape string) error {
	if len(l.Items) < min {
		return &Error{Msg: "expected " + shape, Pos: l.Pos}
	}
	return nil
}

func sfQuote(in *Interp, l *List, e *env) (any, error) {
	if len(l.Items) != 2 {
		return nil, &Error{Msg: "expected (quote form)", Pos: l.Pos}
	}
	return quoteData(l.Items[1]), nil
}

func sfIf(in *Interp, l *List, e *env) (any, error) {
	if len(l.Items) < 3 || len(l.Items) > 4 {
		return nil, &Error{Msg: "expected (if test then else?)", Pos: l.Pos}
	}
	t, err := in.val(l.Items[1], e)
	if err != nil {
		return nil, err
	}
	if Truthy(t) {
		return in.eval(l.Items[2], e)
	}
	if len(l.Items) == 4 {
		return in.eval(l.Items[3], e)
	}
	return nil, nil
}

func sfIfNot(in *Interp, l *List, e *env) (any, error) {
	if len(l.Items) < 3 || len(l.Items) > 4 {
		return nil, &Error{Msg: "expected (if-not test then else?)", Pos: l.Pos}
	}
	t, err := in.val(l.Items[1], e)
	if err != nil {
		return nil, err
	}
	if !Truthy(t) {
		return in.eval(l.Items[2], e)
	}
	if len(l.Items) == 4 {
		return in.eval(l.Items[3], e)
	}
	return nil, nil
}

func sfDo(in *Interp, l *List, e *env) (any, error) { return in.body(l.Items[1:], e) }

func (in *Interp) letEnv(l *List, e *env, form string) (*env, error) {
	if err := need(l, 2, "("+form+" [bindings] body)"); err != nil {
		return nil, err
	}
	bs, ok := l.Items[1].(Vector)
	if !ok || len(bs)%2 != 0 {
		return nil, &Error{Msg: form + " needs a vector of name and value pairs", Pos: l.Pos}
	}
	ne := newEnv(e)
	for i := 0; i < len(bs); i += 2 {
		v, err := in.val(bs[i+1], ne)
		if err != nil {
			return nil, err
		}
		if err := in.bind(bs[i], v, ne); err != nil {
			return nil, errAt(l.Pos, err)
		}
	}
	return ne, nil
}

func sfLet(in *Interp, l *List, e *env) (any, error) {
	ne, err := in.letEnv(l, e, "let")
	if err != nil {
		return nil, err
	}
	return in.body(l.Items[2:], ne)
}

func sfLoop(in *Interp, l *List, e *env) (any, error) {
	ne, err := in.letEnv(l, e, "loop")
	if err != nil {
		return nil, err
	}
	bs := l.Items[1].(Vector)
	for {
		v, err := in.body(l.Items[2:], ne)
		if err != nil {
			return nil, err
		}
		r, ok := v.(*recurSig)
		if !ok {
			return v, nil
		}
		if len(r.args) != len(bs)/2 {
			return nil, &Error{Msg: fmt.Sprintf("recur takes %d arguments in this loop, got %d", len(bs)/2, len(r.args)), Pos: l.Pos}
		}
		ne = newEnv(e)
		for i, a := range r.args {
			if err := in.bind(bs[2*i], a, ne); err != nil {
				return nil, errAt(l.Pos, err)
			}
		}
	}
}

func sfRecur(in *Interp, l *List, e *env) (any, error) {
	args := make([]any, len(l.Items)-1)
	for i, a := range l.Items[1:] {
		v, err := in.val(a, e)
		if err != nil {
			return nil, err
		}
		args[i] = v
	}
	return &recurSig{args}, nil
}

func (in *Interp) makeFn(name string, forms []any, e *env, p Pos) (*Fn, error) {
	fn := &Fn{Name: name, env: e, Pos: p}
	if len(forms) == 0 {
		return nil, &Error{Msg: "a fn needs a parameter vector", Pos: p}
	}
	if _, ok := forms[0].(Vector); ok {
		forms = []any{&List{Items: forms, Pos: p}}
	}
	for _, f := range forms {
		l, ok := f.(*List)
		if !ok || len(l.Items) == 0 {
			return nil, &Error{Msg: "a fn needs a parameter vector", Pos: p}
		}
		params, ok := l.Items[0].(Vector)
		if !ok {
			return nil, &Error{Msg: "a fn needs a parameter vector", Pos: p}
		}
		ar := arity{body: l.Items[1:]}
		for i := 0; i < len(params); i++ {
			if s, ok := params[i].(Symbol); ok && s.Name == "&" {
				if i+2 != len(params) {
					return nil, &Error{Msg: "& must come before the last parameter", Pos: p}
				}
				ar.rest = params[i+1]
				break
			}
			ar.params = append(ar.params, params[i])
		}
		fn.arities = append(fn.arities, ar)
	}
	return fn, nil
}

func sfFn(in *Interp, l *List, e *env) (any, error) {
	forms := l.Items[1:]
	name := ""
	if len(forms) > 0 {
		if s, ok := forms[0].(Symbol); ok {
			name, forms = s.Name, forms[1:]
		}
	}
	return in.makeFn(name, forms, e, l.Pos)
}

func defName(l *List, form string) (string, error) {
	if len(l.Items) < 2 {
		return "", &Error{Msg: "expected (" + form + " name ...)", Pos: l.Pos}
	}
	s, ok := l.Items[1].(Symbol)
	if !ok {
		return "", &Error{Msg: form + " needs a name", Pos: l.Pos}
	}
	if strings.Contains(s.Name, "/") {
		return "", &Error{Msg: "cannot define " + s.Name + "; names with / belong to Switchboard", Pos: s.Pos}
	}
	return s.Name, nil
}

func (in *Interp) define(name string, v any, p Pos) error {
	if in.builtins[name] {
		return &Error{Msg: "cannot redefine " + name + ", a built-in", Pos: p}
	}
	in.globals[name] = v
	return nil
}

func sfDef(in *Interp, l *List, e *env) (any, error) {
	name, err := defName(l, "def")
	if err != nil {
		return nil, err
	}
	rest := l.Items[2:]
	if len(rest) == 2 {
		if _, ok := rest[0].(string); ok {
			rest = rest[1:]
		}
	}
	if len(rest) != 1 {
		return nil, &Error{Msg: "expected (def name value)", Pos: l.Pos}
	}
	v, err := in.val(rest[0], e)
	if err != nil {
		return nil, err
	}
	if fn, ok := v.(*Fn); ok && fn.Name == "" {
		fn.Name = name
	}
	return nil, in.define(name, v, l.Pos)
}

func sfDefn(in *Interp, l *List, e *env) (any, error) {
	name, err := defName(l, "defn")
	if err != nil {
		return nil, err
	}
	forms := l.Items[2:]
	if len(forms) > 0 {
		if _, ok := forms[0].(string); ok {
			forms = forms[1:]
		}
	}
	if len(forms) > 0 {
		if _, ok := forms[0].(*mapLit); ok {
			forms = forms[1:]
		}
	}
	fn, err := in.makeFn(name, forms, e, l.Pos)
	if err != nil {
		return nil, err
	}
	return nil, in.define(name, fn, l.Pos)
}

func sfWhen(in *Interp, l *List, e *env) (any, error) {
	if err := need(l, 2, "(when test body)"); err != nil {
		return nil, err
	}
	t, err := in.val(l.Items[1], e)
	if err != nil || !Truthy(t) {
		return nil, err
	}
	return in.body(l.Items[2:], e)
}

func sfWhenNot(in *Interp, l *List, e *env) (any, error) {
	if err := need(l, 2, "(when-not test body)"); err != nil {
		return nil, err
	}
	t, err := in.val(l.Items[1], e)
	if err != nil || Truthy(t) {
		return nil, err
	}
	return in.body(l.Items[2:], e)
}

func sfCond(in *Interp, l *List, e *env) (any, error) {
	cl := l.Items[1:]
	if len(cl)%2 != 0 {
		return nil, &Error{Msg: "cond needs test and expression pairs", Pos: l.Pos}
	}
	for i := 0; i < len(cl); i += 2 {
		if k, ok := cl[i].(Keyword); ok && k == "else" {
			return in.eval(cl[i+1], e)
		}
		t, err := in.val(cl[i], e)
		if err != nil {
			return nil, err
		}
		if Truthy(t) {
			return in.eval(cl[i+1], e)
		}
	}
	return nil, nil
}

func sfAnd(in *Interp, l *List, e *env) (any, error) {
	var v any = true
	for _, f := range l.Items[1:] {
		var err error
		if v, err = in.val(f, e); err != nil || !Truthy(v) {
			return v, err
		}
	}
	return v, nil
}

func sfOr(in *Interp, l *List, e *env) (any, error) {
	var v any
	for _, f := range l.Items[1:] {
		var err error
		if v, err = in.val(f, e); err != nil || Truthy(v) {
			return v, err
		}
	}
	return v, nil
}

func (in *Interp) testBinding(l *List, e *env, form string, some bool) (*env, bool, error) {
	if err := need(l, 3, "("+form+" [name test] then else?)"); err != nil {
		return nil, false, err
	}
	bs, ok := l.Items[1].(Vector)
	if !ok || len(bs) != 2 {
		return nil, false, &Error{Msg: form + " needs one name and value pair", Pos: l.Pos}
	}
	v, err := in.val(bs[1], e)
	if err != nil {
		return nil, false, err
	}
	pass := Truthy(v)
	if some {
		pass = v != nil
	}
	if !pass {
		return nil, false, nil
	}
	ne := newEnv(e)
	if err := in.bind(bs[0], v, ne); err != nil {
		return nil, false, errAt(l.Pos, err)
	}
	return ne, true, nil
}

func sfIfLet(in *Interp, l *List, e *env) (any, error)  { return in.ifBinding(l, e, "if-let", false) }
func sfIfSome(in *Interp, l *List, e *env) (any, error) { return in.ifBinding(l, e, "if-some", true) }

func (in *Interp) ifBinding(l *List, e *env, form string, some bool) (any, error) {
	if len(l.Items) > 4 {
		return nil, &Error{Msg: "expected (" + form + " [name test] then else?)", Pos: l.Pos}
	}
	ne, ok, err := in.testBinding(l, e, form, some)
	if err != nil {
		return nil, err
	}
	if ok {
		return in.eval(l.Items[2], ne)
	}
	if len(l.Items) == 4 {
		return in.eval(l.Items[3], e)
	}
	return nil, nil
}

func sfWhenLet(in *Interp, l *List, e *env) (any, error) {
	return in.whenBinding(l, e, "when-let", false)
}
func sfWhenSome(in *Interp, l *List, e *env) (any, error) {
	return in.whenBinding(l, e, "when-some", true)
}

func (in *Interp) whenBinding(l *List, e *env, form string, some bool) (any, error) {
	ne, ok, err := in.testBinding(l, e, form, some)
	if err != nil || !ok {
		return nil, err
	}
	return in.body(l.Items[2:], ne)
}

func thread(x any, form any, last bool) any {
	switch f := form.(type) {
	case *List:
		if len(f.Items) == 0 {
			return &List{Items: []any{f, x}}
		}
		items := []any{f.Items[0]}
		if last {
			items = append(append(items, f.Items[1:]...), x)
		} else {
			items = append(append(items, x), f.Items[1:]...)
		}
		return &List{Items: items, Pos: f.Pos}
	}
	return &List{Items: []any{form, x}, Pos: posOf(form)}
}

func quoted(v any) any { return &List{Items: []any{Symbol{Name: "quote"}, v}} }

func sfThreadFirst(in *Interp, l *List, e *env) (any, error) { return in.threadAll(l, e, false) }
func sfThreadLast(in *Interp, l *List, e *env) (any, error)  { return in.threadAll(l, e, true) }

func (in *Interp) threadAll(l *List, e *env, last bool) (any, error) {
	if err := need(l, 2, "(-> x forms)"); err != nil {
		return nil, err
	}
	x := l.Items[1]
	for _, f := range l.Items[2:] {
		x = thread(x, f, last)
	}
	return in.eval(x, e)
}

func sfSomeThread(in *Interp, l *List, e *env) (any, error) {
	if err := need(l, 2, "(some-> x forms)"); err != nil {
		return nil, err
	}
	last := l.Items[0].(Symbol).Name == "some->>"
	v, err := in.val(l.Items[1], e)
	if err != nil {
		return nil, err
	}
	for _, f := range l.Items[2:] {
		if v == nil {
			return nil, nil
		}
		if v, err = in.val(thread(quoted(v), f, last), e); err != nil {
			return nil, err
		}
	}
	return v, nil
}

func sfCondThread(in *Interp, l *List, e *env) (any, error) {
	if err := need(l, 2, "(cond-> x test form ...)"); err != nil {
		return nil, err
	}
	last := l.Items[0].(Symbol).Name == "cond->>"
	cl := l.Items[2:]
	if len(cl)%2 != 0 {
		return nil, &Error{Msg: "cond-> needs test and form pairs", Pos: l.Pos}
	}
	v, err := in.val(l.Items[1], e)
	if err != nil {
		return nil, err
	}
	for i := 0; i < len(cl); i += 2 {
		t, err := in.val(cl[i], e)
		if err != nil {
			return nil, err
		}
		if Truthy(t) {
			if v, err = in.val(thread(quoted(v), cl[i+1], last), e); err != nil {
				return nil, err
			}
		}
	}
	return v, nil
}

func sfCase(in *Interp, l *List, e *env) (any, error) {
	if err := need(l, 2, "(case x k v ... default?)"); err != nil {
		return nil, err
	}
	v, err := in.val(l.Items[1], e)
	if err != nil {
		return nil, err
	}
	cl := l.Items[2:]
	for i := 0; i+1 < len(cl); i += 2 {
		if group, ok := cl[i].(*List); ok {
			for _, k := range group.Items {
				if Equal(quoteData(k), v) {
					return in.eval(cl[i+1], e)
				}
			}
			continue
		}
		if Equal(quoteData(cl[i]), v) {
			return in.eval(cl[i+1], e)
		}
	}
	if len(cl)%2 == 1 {
		return in.eval(cl[len(cl)-1], e)
	}
	return nil, &Error{Msg: "no case matches " + Pr(v), Pos: l.Pos}
}

type seqStep struct {
	kind string
	pat  any
	expr any
}

func seqSteps(l *List, form string) ([]seqStep, error) {
	if err := need(l, 2, "("+form+" [x xs] body)"); err != nil {
		return nil, err
	}
	bs, ok := l.Items[1].(Vector)
	if !ok || len(bs)%2 != 0 {
		return nil, &Error{Msg: form + " needs a vector of name and collection pairs", Pos: l.Pos}
	}
	var out []seqStep
	for i := 0; i < len(bs); i += 2 {
		if k, ok := bs[i].(Keyword); ok {
			switch k {
			case "when", "while", "let":
				out = append(out, seqStep{kind: string(k), expr: bs[i+1]})
				continue
			}
			return nil, &Error{Msg: fmt.Sprintf("%s does not take :%s", form, k), Pos: l.Pos}
		}
		out = append(out, seqStep{kind: "in", pat: bs[i], expr: bs[i+1]})
	}
	return out, nil
}

func (in *Interp) walkSeq(steps []seqStep, e *env, l *List, each func(*env) error) error {
	if len(steps) == 0 {
		return each(e)
	}
	s := steps[0]
	switch s.kind {
	case "when":
		t, err := in.val(s.expr, e)
		if err != nil || !Truthy(t) {
			return err
		}
		return in.walkSeq(steps[1:], e, l, each)
	case "while":
		t, err := in.val(s.expr, e)
		if err != nil {
			return err
		}
		if !Truthy(t) {
			return errStopWhile
		}
		return in.walkSeq(steps[1:], e, l, each)
	case "let":
		ne, err := in.letEnv(&List{Items: []any{nil, s.expr}, Pos: l.Pos}, e, ":let")
		if err != nil {
			return err
		}
		return in.walkSeq(steps[1:], ne, l, each)
	}
	coll, err := in.val(s.expr, e)
	if err != nil {
		return err
	}
	items, ok := seqItems(coll)
	if !ok {
		return &Error{Msg: fmt.Sprintf("cannot loop over a %s", TypeName(coll)), Pos: l.Pos}
	}
	for _, it := range items {
		ne := newEnv(e)
		if err := in.bind(s.pat, it, ne); err != nil {
			return errAt(l.Pos, err)
		}
		if err := in.walkSeq(steps[1:], ne, l, each); err != nil {
			if err == errStopWhile {
				return nil
			}
			return err
		}
	}
	return nil
}

var errStopWhile = errors.New("stop")

func sfDoseq(in *Interp, l *List, e *env) (any, error) {
	steps, err := seqSteps(l, "doseq")
	if err != nil {
		return nil, err
	}
	err = in.walkSeq(steps, e, l, func(ne *env) error {
		_, err := in.body(l.Items[2:], ne)
		return err
	})
	return nil, err
}

func sfFor(in *Interp, l *List, e *env) (any, error) {
	steps, err := seqSteps(l, "for")
	if err != nil {
		return nil, err
	}
	if len(l.Items) != 3 {
		return nil, &Error{Msg: "for takes one body form", Pos: l.Pos}
	}
	var out Vector
	err = in.walkSeq(steps, e, l, func(ne *env) error {
		v, err := in.val(l.Items[2], ne)
		if err != nil {
			return err
		}
		out = append(out, v)
		return checkSize(len(out))
	})
	return out, err
}

func sfDotimes(in *Interp, l *List, e *env) (any, error) {
	if err := need(l, 2, "(dotimes [i n] body)"); err != nil {
		return nil, err
	}
	bs, ok := l.Items[1].(Vector)
	if !ok || len(bs) != 2 {
		return nil, &Error{Msg: "dotimes needs [name count]", Pos: l.Pos}
	}
	n, err := in.val(bs[1], e)
	if err != nil {
		return nil, err
	}
	c, ok := n.(int64)
	if !ok {
		return nil, &Error{Msg: "dotimes needs a whole number count", Pos: l.Pos}
	}
	for i := int64(0); i < c; i++ {
		ne := newEnv(e)
		if err := in.bind(bs[0], i, ne); err != nil {
			return nil, err
		}
		if _, err := in.body(l.Items[2:], ne); err != nil {
			return nil, err
		}
	}
	return nil, nil
}

func sfComment(in *Interp, l *List, e *env) (any, error) { return nil, nil }

func sfTry(in *Interp, l *List, e *env) (any, error) {
	body := l.Items[1:]
	var catch *List
	if n := len(body); n > 0 {
		if c, ok := body[n-1].(*List); ok && len(c.Items) >= 3 {
			if s, ok := c.Items[0].(Symbol); ok && s.Name == "catch" {
				catch, body = c, body[:n-1]
			}
		}
	}
	v, err := in.body(body, e)
	if err == nil {
		if _, ok := v.(*recurSig); ok {
			return nil, &Error{Msg: "recur cannot cross try", Pos: l.Pos}
		}
		return v, nil
	}
	if catch == nil || isBudget(err) {
		return nil, err
	}
	ne := newEnv(e)
	msg := err.Error()
	var data any
	var le *Error
	if errors.As(err, &le) {
		msg, data = le.Msg, le.Data
	}
	if err := in.bind(catch.Items[2], MapOf(Keyword("message"), msg, Keyword("data"), data), ne); err != nil {
		return nil, err
	}
	return in.body(catch.Items[3:], ne)
}

func (in *Interp) Names() []string {
	out := make([]string, 0, len(in.globals))
	for k := range in.globals {
		out = append(out, k)
	}
	sort.Strings(out)
	return out
}

func SpecialForms() []string {
	out := make([]string, 0, len(specials))
	for k := range specials {
		out = append(out, k)
	}
	sort.Strings(out)
	return out
}

type State struct {
	maxSteps int
	maxTime  time.Duration
	steps    int
	deadline time.Time
	depth    int
	running  bool
	callPos  Pos
	at       time.Time
}

func (in *Interp) Suspend() State {
	st := State{in.MaxSteps, in.MaxTime, in.steps, in.deadline, in.depth, in.running, in.callPos, time.Now()}
	in.running = false
	return st
}

func (in *Interp) Resume(st State) {
	in.MaxSteps, in.MaxTime = st.maxSteps, st.maxTime
	in.steps, in.depth, in.running, in.callPos = st.steps, st.depth, st.running, st.callPos
	in.deadline = st.deadline
	if !st.deadline.IsZero() {
		in.deadline = st.deadline.Add(time.Since(st.at))
	}
}

func ReadData(src string) (any, error) {
	forms, err := Read("data", src)
	if err != nil {
		return nil, err
	}
	if len(forms) != 1 {
		return nil, fmt.Errorf("expected one value, got %d", len(forms))
	}
	return quoteData(forms[0]), nil
}
