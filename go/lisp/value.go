package lisp

import (
	"fmt"
	"regexp"
	"sort"
)

type Pos struct {
	File      string
	Line, Col int
}

func (p Pos) String() string {
	if p.Line == 0 {
		return p.File
	}
	return fmt.Sprintf("%s:%d:%d", p.File, p.Line, p.Col)
}

type Keyword string

type Symbol struct {
	Name string
	Pos  Pos
}

type List struct {
	Items []any
	Pos   Pos
}

type Vector []any

type Map struct {
	keys []any
	vals map[any]any
}

type Set struct {
	keys []any
	has  map[any]bool
}

type Regex struct{ Re *regexp.Regexp }

type Atom struct{ Val any }

type Fn struct {
	Name    string
	arities []arity
	env     *env
	Pos     Pos
}

type arity struct {
	params []any
	rest   any
	body   []any
}

type Builtin struct {
	Name string
	F    func(in *Interp, args []any) (any, error)
}

type Error struct {
	Msg   string
	Pos   Pos
	Trace []Pos
	Data  any
}

func (e *Error) Error() string {
	if e.Pos.File == "" && e.Pos.Line == 0 {
		return e.Msg
	}
	return e.Pos.String() + ": " + e.Msg
}

func NewMap() *Map { return &Map{vals: map[any]any{}} }

func MapOf(kv ...any) *Map {
	m := NewMap()
	for i := 0; i+1 < len(kv); i += 2 {
		m.set(kv[i], kv[i+1])
	}
	return m
}

type compositeKey struct{ s string }

func hashKey(k any) any {
	switch k.(type) {
	case nil, bool, int64, string, Keyword:
		return k
	case float64:
		f := k.(float64)
		if f == float64(int64(f)) {
			return int64(f)
		}
		return f
	}
	return compositeKey{Pr(k)}
}

func (m *Map) Len() int {
	if m == nil {
		return 0
	}
	return len(m.keys)
}

func (m *Map) Get(k any) (any, bool) {
	if m == nil {
		return nil, false
	}
	v, ok := m.vals[hashKey(k)]
	return v, ok
}

func (m *Map) Keys() []any {
	if m == nil {
		return nil
	}
	return m.keys
}

func (m *Map) set(k, v any) {
	h := hashKey(k)
	if _, ok := m.vals[h]; !ok {
		m.keys = append(m.keys, k)
	}
	m.vals[h] = v
}

func (m *Map) clone() *Map {
	out := &Map{keys: make([]any, 0, m.Len()+1), vals: make(map[any]any, m.Len()+1)}
	if m != nil {
		out.keys = append(out.keys, m.keys...)
		for k, v := range m.vals {
			out.vals[k] = v
		}
	}
	return out
}

func (m *Map) Assoc(k, v any) *Map {
	out := m.clone()
	out.set(k, v)
	return out
}

func (m *Map) Dissoc(k any) *Map {
	out := m.clone()
	h := hashKey(k)
	if _, ok := out.vals[h]; !ok {
		return out
	}
	delete(out.vals, h)
	for i, x := range out.keys {
		if hashKey(x) == h {
			out.keys = append(out.keys[:i:i], out.keys[i+1:]...)
			break
		}
	}
	return out
}

func NewSet(items ...any) *Set {
	s := &Set{has: map[any]bool{}}
	for _, x := range items {
		s.add(x)
	}
	return s
}

func (s *Set) add(x any) {
	h := hashKey(x)
	if !s.has[h] {
		s.has[h] = true
		s.keys = append(s.keys, x)
	}
}

func (s *Set) Items() []any { return s.keys }

func (s *Set) Has(x any) bool { return s != nil && s.has[hashKey(x)] }

func (s *Set) conj(xs ...any) *Set {
	out := NewSet(s.keys...)
	for _, x := range xs {
		out.add(x)
	}
	return out
}

func Truthy(v any) bool {
	switch x := v.(type) {
	case nil:
		return false
	case bool:
		return x
	}
	return true
}

func TypeName(v any) string {
	switch v.(type) {
	case nil:
		return "nil"
	case bool:
		return "boolean"
	case int64, float64:
		return "number"
	case string:
		return "string"
	case Keyword:
		return "keyword"
	case Symbol:
		return "symbol"
	case *List:
		return "list"
	case Vector:
		return "vector"
	case *Map:
		return "map"
	case *Set:
		return "set"
	case *Fn, *Builtin:
		return "function"
	case *Regex:
		return "regex"
	case *Atom:
		return "atom"
	}
	return fmt.Sprintf("%T", v)
}

func Equal(a, b any) bool {
	switch x := a.(type) {
	case int64, float64:
		fa, ok1 := toFloat(a)
		fb, ok2 := toFloat(b)
		return ok1 && ok2 && fa == fb
	case *List, Vector:
		xs, ok := seqItems(b)
		if !ok {
			return false
		}
		if _, isMap := b.(*Map); isMap {
			return false
		}
		if _, isSet := b.(*Set); isSet {
			return false
		}
		ys, _ := seqItems(x)
		if len(xs) != len(ys) {
			return false
		}
		for i := range xs {
			if !Equal(ys[i], xs[i]) {
				return false
			}
		}
		return true
	case *Map:
		y, ok := b.(*Map)
		if !ok || x.Len() != y.Len() {
			return false
		}
		for _, k := range x.keys {
			yv, ok := y.Get(k)
			xv, _ := x.Get(k)
			if !ok || !Equal(xv, yv) {
				return false
			}
		}
		return true
	case *Set:
		y, ok := b.(*Set)
		if !ok || len(x.keys) != len(y.keys) {
			return false
		}
		for _, k := range x.keys {
			if !y.Has(k) {
				return false
			}
		}
		return true
	case Symbol:
		y, ok := b.(Symbol)
		return ok && x.Name == y.Name
	case *Regex:
		y, ok := b.(*Regex)
		return ok && x.Re.String() == y.Re.String()
	}
	if _, ok := b.(Symbol); ok {
		return false
	}
	switch b.(type) {
	case *List, Vector, *Map, *Set, *Regex:
		return false
	}
	return a == b
}

func toFloat(v any) (float64, bool) {
	switch x := v.(type) {
	case int64:
		return float64(x), true
	case float64:
		return x, true
	}
	return 0, false
}

func seqItems(v any) ([]any, bool) {
	switch x := v.(type) {
	case nil:
		return nil, true
	case *List:
		return x.Items, true
	case Vector:
		return x, true
	case *Set:
		return x.keys, true
	case *Map:
		out := make([]any, 0, x.Len())
		for _, k := range x.keys {
			v, _ := x.Get(k)
			out = append(out, Vector{k, v})
		}
		return out, true
	case string:
		out := make([]any, 0, len(x))
		for _, r := range x {
			out = append(out, string(r))
		}
		return out, true
	}
	return nil, false
}

func compare(a, b any) (int, error) {
	if fa, ok := toFloat(a); ok {
		fb, ok := toFloat(b)
		if !ok {
			return 0, fmt.Errorf("cannot compare a number with a %s", TypeName(b))
		}
		switch {
		case fa < fb:
			return -1, nil
		case fa > fb:
			return 1, nil
		}
		return 0, nil
	}
	switch x := a.(type) {
	case nil:
		if b == nil {
			return 0, nil
		}
		return -1, nil
	case string:
		if y, ok := b.(string); ok {
			return cmpStrings(x, y), nil
		}
	case Keyword:
		if y, ok := b.(Keyword); ok {
			return cmpStrings(string(x), string(y)), nil
		}
	case bool:
		if y, ok := b.(bool); ok {
			switch {
			case x == y:
				return 0, nil
			case !x:
				return -1, nil
			}
			return 1, nil
		}
	case Vector:
		if y, ok := b.(Vector); ok {
			for i := 0; i < len(x) && i < len(y); i++ {
				if c, err := compare(x[i], y[i]); err != nil || c != 0 {
					return c, err
				}
			}
			return cmpInts(len(x), len(y)), nil
		}
	}
	if b == nil {
		return 1, nil
	}
	return 0, fmt.Errorf("cannot compare a %s with a %s", TypeName(a), TypeName(b))
}

func cmpStrings(a, b string) int {
	switch {
	case a < b:
		return -1
	case a > b:
		return 1
	}
	return 0
}

func cmpInts(a, b int) int {
	switch {
	case a < b:
		return -1
	case a > b:
		return 1
	}
	return 0
}

func sortItems(items []any, key func(any) (any, error), desc func(a, b any) (bool, error)) error {
	var err error
	keys := items
	if key != nil {
		keys = make([]any, len(items))
		for i, x := range items {
			if keys[i], err = key(x); err != nil {
				return err
			}
		}
	}
	idx := make([]int, len(items))
	for i := range idx {
		idx[i] = i
	}
	sort.SliceStable(idx, func(i, j int) bool {
		if err != nil {
			return false
		}
		if desc != nil {
			less, e := desc(keys[idx[i]], keys[idx[j]])
			if e != nil {
				err = e
			}
			return less
		}
		c, e := compare(keys[idx[i]], keys[idx[j]])
		if e != nil {
			err = e
		}
		return c < 0
	})
	if err != nil {
		return err
	}
	out := make([]any, len(items))
	for i, j := range idx {
		out[i] = items[j]
	}
	copy(items, out)
	return nil
}
