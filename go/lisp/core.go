package lisp

import (
	"fmt"
	"math"
	"regexp"
	"strings"
)

const (
	MaxItems  = 100000
	MaxString = 1 << 20
)

func checkSize(n int) error {
	if n > MaxItems {
		return fmt.Errorf("a collection grew past %d items", MaxItems)
	}
	return nil
}

func checkString(s string) (any, error) {
	if len(s) > MaxString {
		return nil, fmt.Errorf("a string grew past %d bytes", MaxString)
	}
	return s, nil
}

func get(coll, key any) (any, bool) {
	switch c := coll.(type) {
	case *Map:
		return c.Get(key)
	case Vector:
		if i, ok := key.(int64); ok && i >= 0 && int(i) < len(c) {
			return c[i], true
		}
	case *Set:
		if c.Has(key) {
			return key, true
		}
	case string:
		if i, ok := key.(int64); ok && i >= 0 && int(i) < len(c) {
			return string(c[i]), true
		}
	}
	return nil, false
}

func nargs(name string, args []any, min, max int) error {
	if len(args) < min || max >= 0 && len(args) > max {
		switch {
		case min == max:
			return fmt.Errorf("%s takes %d arguments, got %d", name, min, len(args))
		case max < 0:
			return fmt.Errorf("%s takes at least %d arguments, got %d", name, min, len(args))
		}
		return fmt.Errorf("%s takes %d to %d arguments, got %d", name, min, max, len(args))
	}
	return nil
}

func items(name string, v any) ([]any, error) {
	xs, ok := seqItems(v)
	if !ok {
		return nil, fmt.Errorf("%s needs a collection, got a %s", name, TypeName(v))
	}
	return xs, nil
}

func number(name string, v any) (any, error) {
	switch v.(type) {
	case int64, float64:
		return v, nil
	}
	return nil, fmt.Errorf("%s needs numbers, got a %s", name, TypeName(v))
}

func toInt(name string, v any) (int64, error) {
	switch x := v.(type) {
	case int64:
		return x, nil
	case float64:
		if x == math.Trunc(x) {
			return int64(x), nil
		}
	}
	return 0, fmt.Errorf("%s needs a whole number, got %s", name, Pr(v))
}

func str(name string, v any) (string, error) {
	s, ok := v.(string)
	if !ok {
		return "", fmt.Errorf("%s needs a string, got a %s", name, TypeName(v))
	}
	return s, nil
}

func arith(name string, args []any, unit int64, iop func(a, b int64) int64, fop func(a, b float64) float64) (any, error) {
	if len(args) == 0 {
		return unit, nil
	}
	acc, err := number(name, args[0])
	if err != nil {
		return nil, err
	}
	if len(args) == 1 && (name == "-") {
		args = []any{unit, acc}
		acc = unit
	}
	for _, a := range args[1:] {
		b, err := number(name, a)
		if err != nil {
			return nil, err
		}
		x, xi := acc.(int64)
		y, yi := b.(int64)
		if xi && yi {
			acc = iop(x, y)
			continue
		}
		fx, _ := toFloat(acc)
		fy, _ := toFloat(b)
		acc = fop(fx, fy)
	}
	return acc, nil
}

func compareChain(name string, args []any, ok func(c int) bool) (any, error) {
	if len(args) == 0 {
		return nil, fmt.Errorf("%s needs at least one argument", name)
	}
	for _, a := range args {
		if _, err := number(name, a); err != nil {
			return nil, err
		}
	}
	for i := 0; i+1 < len(args); i++ {
		c, err := compare(args[i], args[i+1])
		if err != nil {
			return nil, err
		}
		if !ok(c) {
			return false, nil
		}
	}
	return true, nil
}

func (in *Interp) call(f any, args ...any) (any, error) {
	return in.applyAt(f, args, in.callPos)
}

func (in *Interp) pred(f any, x any) (bool, error) {
	v, err := in.call(f, x)
	return Truthy(v), err
}

func conj(coll any, xs ...any) (any, error) {
	switch c := coll.(type) {
	case nil:
		out := make([]any, 0, len(xs))
		for i := len(xs) - 1; i >= 0; i-- {
			out = append(out, xs[i])
		}
		return &List{Items: out}, nil
	case Vector:
		out := append(append(make(Vector, 0, len(c)+len(xs)), c...), xs...)
		return out, checkSize(len(out))
	case *List:
		out := make([]any, 0, len(c.Items)+len(xs))
		for i := len(xs) - 1; i >= 0; i-- {
			out = append(out, xs[i])
		}
		out = append(out, c.Items...)
		return &List{Items: out}, checkSize(len(out))
	case *Set:
		return c.conj(xs...), nil
	case *Map:
		out := c.clone()
		for _, x := range xs {
			switch e := x.(type) {
			case Vector:
				if len(e) != 2 {
					return nil, fmt.Errorf("conj onto a map needs [key value] pairs")
				}
				out.set(e[0], e[1])
			case *Map:
				for _, k := range e.keys {
					v, _ := e.Get(k)
					out.set(k, v)
				}
			case nil:
			default:
				return nil, fmt.Errorf("conj onto a map needs [key value] pairs")
			}
		}
		return out, checkSize(out.Len())
	}
	return nil, fmt.Errorf("cannot conj onto a %s", TypeName(coll))
}

func assocIn(m any, path []any, v any) (any, error) {
	if len(path) == 0 {
		return v, nil
	}
	cur, _ := get(m, path[0])
	inner, err := assocIn(cur, path[1:], v)
	if err != nil {
		return nil, err
	}
	return assoc(m, path[0], inner)
}

func assoc(m any, k, v any) (any, error) {
	switch c := m.(type) {
	case nil:
		return MapOf(k, v), nil
	case *Map:
		out := c.Assoc(k, v)
		return out, checkSize(out.Len())
	case Vector:
		i, ok := k.(int64)
		if !ok || i < 0 || int(i) > len(c) {
			return nil, fmt.Errorf("assoc index %s is out of range", Pr(k))
		}
		out := append(Vector(nil), c...)
		if int(i) == len(c) {
			return append(out, v), nil
		}
		out[i] = v
		return out, nil
	}
	return nil, fmt.Errorf("cannot assoc onto a %s", TypeName(m))
}

func listOf(xs []any) *List { return &List{Items: xs} }

func installCore(in *Interp) {
	def := in.DefFn
	def("+", func(_ *Interp, a []any) (any, error) {
		return arith("+", a, 0, func(x, y int64) int64 { return x + y }, func(x, y float64) float64 { return x + y })
	})
	def("*", func(_ *Interp, a []any) (any, error) {
		return arith("*", a, 1, func(x, y int64) int64 { return x * y }, func(x, y float64) float64 { return x * y })
	})
	def("-", func(_ *Interp, a []any) (any, error) {
		if len(a) == 0 {
			return nil, fmt.Errorf("- needs at least one argument")
		}
		return arith("-", a, 0, func(x, y int64) int64 { return x - y }, func(x, y float64) float64 { return x - y })
	})
	def("/", func(_ *Interp, a []any) (any, error) {
		if len(a) == 0 {
			return nil, fmt.Errorf("/ needs at least one argument")
		}
		if len(a) == 1 {
			a = []any{int64(1), a[0]}
		}
		acc, err := number("/", a[0])
		if err != nil {
			return nil, err
		}
		for _, x := range a[1:] {
			y, err := number("/", x)
			if err != nil {
				return nil, err
			}
			if f, _ := toFloat(y); f == 0 {
				return nil, fmt.Errorf("divide by zero")
			}
			xi, ok1 := acc.(int64)
			yi, ok2 := y.(int64)
			if ok1 && ok2 && xi%yi == 0 {
				acc = xi / yi
				continue
			}
			fx, _ := toFloat(acc)
			fy, _ := toFloat(y)
			acc = fx / fy
		}
		return acc, nil
	})
	intOp := func(name string, f func(x, y int64) int64, ff func(x, y float64) float64) {
		def(name, func(_ *Interp, a []any) (any, error) {
			if err := nargs(name, a, 2, 2); err != nil {
				return nil, err
			}
			if _, err := number(name, a[0]); err != nil {
				return nil, err
			}
			if _, err := number(name, a[1]); err != nil {
				return nil, err
			}
			if f, _ := toFloat(a[1]); f == 0 {
				return nil, fmt.Errorf("divide by zero")
			}
			x, xi := a[0].(int64)
			y, yi := a[1].(int64)
			if xi && yi {
				return f(x, y), nil
			}
			fx, _ := toFloat(a[0])
			fy, _ := toFloat(a[1])
			return ff(fx, fy), nil
		})
	}
	intOp("quot", func(x, y int64) int64 { return x / y }, func(x, y float64) float64 { return math.Trunc(x / y) })
	intOp("rem", func(x, y int64) int64 { return x % y }, math.Mod)
	intOp("mod", func(x, y int64) int64 {
		m := x % y
		if m != 0 && (m < 0) != (y < 0) {
			m += y
		}
		return m
	}, func(x, y float64) float64 {
		m := math.Mod(x, y)
		if m != 0 && (m < 0) != (y < 0) {
			m += y
		}
		return m
	})
	def("inc", func(_ *Interp, a []any) (any, error) {
		if err := nargs("inc", a, 1, 1); err != nil {
			return nil, err
		}
		return arith("inc", []any{a[0], int64(1)}, 0, func(x, y int64) int64 { return x + y }, func(x, y float64) float64 { return x + y })
	})
	def("dec", func(_ *Interp, a []any) (any, error) {
		if err := nargs("dec", a, 1, 1); err != nil {
			return nil, err
		}
		return arith("dec", []any{a[0], int64(1)}, 0, func(x, y int64) int64 { return x - y }, func(x, y float64) float64 { return x - y })
	})
	pick := func(name string, want int) {
		def(name, func(_ *Interp, a []any) (any, error) {
			if err := nargs(name, a, 1, -1); err != nil {
				return nil, err
			}
			best, err := number(name, a[0])
			if err != nil {
				return nil, err
			}
			for _, x := range a[1:] {
				if _, err := number(name, x); err != nil {
					return nil, err
				}
				if c, _ := compare(x, best); c == want {
					best = x
				}
			}
			return best, nil
		})
	}
	pick("max", 1)
	pick("min", -1)
	def("abs", func(_ *Interp, a []any) (any, error) {
		if err := nargs("abs", a, 1, 1); err != nil {
			return nil, err
		}
		switch x := a[0].(type) {
		case int64:
			if x < 0 {
				return -x, nil
			}
			return x, nil
		case float64:
			return math.Abs(x), nil
		}
		return nil, fmt.Errorf("abs needs a number")
	})
	def("int", func(_ *Interp, a []any) (any, error) {
		if err := nargs("int", a, 1, 1); err != nil {
			return nil, err
		}
		switch x := a[0].(type) {
		case int64:
			return x, nil
		case float64:
			return int64(x), nil
		}
		return nil, fmt.Errorf("int needs a number, got a %s", TypeName(a[0]))
	})
	def("double", func(_ *Interp, a []any) (any, error) {
		if err := nargs("double", a, 1, 1); err != nil {
			return nil, err
		}
		f, ok := toFloat(a[0])
		if !ok {
			return nil, fmt.Errorf("double needs a number, got a %s", TypeName(a[0]))
		}
		return f, nil
	})
	def("round", func(_ *Interp, a []any) (any, error) {
		if err := nargs("round", a, 1, 1); err != nil {
			return nil, err
		}
		f, ok := toFloat(a[0])
		if !ok {
			return nil, fmt.Errorf("round needs a number")
		}
		return int64(math.Round(f)), nil
	})
	def("=", func(_ *Interp, a []any) (any, error) {
		for i := 0; i+1 < len(a); i++ {
			if !Equal(a[i], a[i+1]) {
				return false, nil
			}
		}
		return true, nil
	})
	def("not=", func(_ *Interp, a []any) (any, error) {
		for i := 0; i+1 < len(a); i++ {
			if !Equal(a[i], a[i+1]) {
				return true, nil
			}
		}
		return false, nil
	})
	def("<", func(_ *Interp, a []any) (any, error) { return compareChain("<", a, func(c int) bool { return c < 0 }) })
	def(">", func(_ *Interp, a []any) (any, error) { return compareChain(">", a, func(c int) bool { return c > 0 }) })
	def("<=", func(_ *Interp, a []any) (any, error) {
		return compareChain("<=", a, func(c int) bool { return c <= 0 })
	})
	def(">=", func(_ *Interp, a []any) (any, error) {
		return compareChain(">=", a, func(c int) bool { return c >= 0 })
	})
	def("==", func(_ *Interp, a []any) (any, error) {
		return compareChain("==", a, func(c int) bool { return c == 0 })
	})
	def("compare", func(_ *Interp, a []any) (any, error) {
		if err := nargs("compare", a, 2, 2); err != nil {
			return nil, err
		}
		c, err := compare(a[0], a[1])
		return int64(c), err
	})
	numPred := func(name string, f func(float64) bool) {
		def(name, func(_ *Interp, a []any) (any, error) {
			if err := nargs(name, a, 1, 1); err != nil {
				return nil, err
			}
			x, ok := toFloat(a[0])
			if !ok {
				return nil, fmt.Errorf("%s needs a number, got a %s", name, TypeName(a[0]))
			}
			return f(x), nil
		})
	}
	numPred("zero?", func(x float64) bool { return x == 0 })
	numPred("pos?", func(x float64) bool { return x > 0 })
	numPred("neg?", func(x float64) bool { return x < 0 })
	numPred("even?", func(x float64) bool { return math.Mod(x, 2) == 0 })
	numPred("odd?", func(x float64) bool { return math.Abs(math.Mod(x, 2)) == 1 })
	typePred := func(name string, f func(any) bool) {
		def(name, func(_ *Interp, a []any) (any, error) {
			if err := nargs(name, a, 1, 1); err != nil {
				return nil, err
			}
			return f(a[0]), nil
		})
	}
	typePred("not", func(x any) bool { return !Truthy(x) })
	typePred("nil?", func(x any) bool { return x == nil })
	typePred("some?", func(x any) bool { return x != nil })
	typePred("true?", func(x any) bool { return x == true })
	typePred("false?", func(x any) bool { return x == false })
	typePred("number?", func(x any) bool { _, ok := toFloat(x); return ok })
	typePred("integer?", func(x any) bool { _, ok := x.(int64); return ok })
	typePred("float?", func(x any) bool { _, ok := x.(float64); return ok })
	typePred("string?", func(x any) bool { _, ok := x.(string); return ok })
	typePred("keyword?", func(x any) bool { _, ok := x.(Keyword); return ok })
	typePred("boolean?", func(x any) bool { _, ok := x.(bool); return ok })
	typePred("map?", func(x any) bool { _, ok := x.(*Map); return ok })
	typePred("vector?", func(x any) bool { _, ok := x.(Vector); return ok })
	typePred("list?", func(x any) bool { _, ok := x.(*List); return ok })
	typePred("set?", func(x any) bool { _, ok := x.(*Set); return ok })
	typePred("fn?", func(x any) bool {
		switch x.(type) {
		case *Fn, *Builtin:
			return true
		}
		return false
	})
	typePred("coll?", func(x any) bool {
		switch x.(type) {
		case *List, Vector, *Map, *Set:
			return true
		}
		return false
	})
	typePred("sequential?", func(x any) bool {
		switch x.(type) {
		case *List, Vector:
			return true
		}
		return false
	})
	def("empty?", func(_ *Interp, a []any) (any, error) {
		if err := nargs("empty?", a, 1, 1); err != nil {
			return nil, err
		}
		xs, err := items("empty?", a[0])
		return len(xs) == 0, err
	})
	def("count", func(_ *Interp, a []any) (any, error) {
		if err := nargs("count", a, 1, 1); err != nil {
			return nil, err
		}
		if s, ok := a[0].(string); ok {
			return int64(len([]rune(s))), nil
		}
		xs, err := items("count", a[0])
		return int64(len(xs)), err
	})
	def("str", func(in *Interp, a []any) (any, error) {
		var b strings.Builder
		for _, x := range a {
			b.WriteString(Str(x))
			if b.Len() > MaxString {
				break
			}
		}
		if err := in.Charge(b.Len() / 64); err != nil {
			return nil, err
		}
		return checkString(b.String())
	})
	def("pr-str", func(_ *Interp, a []any) (any, error) {
		parts := make([]string, len(a))
		for i, x := range a {
			parts[i] = Pr(x)
		}
		return checkString(strings.Join(parts, " "))
	})
	def("keyword", func(_ *Interp, a []any) (any, error) {
		if err := nargs("keyword", a, 1, 1); err != nil {
			return nil, err
		}
		switch x := a[0].(type) {
		case Keyword:
			return x, nil
		case string:
			return Keyword(x), nil
		}
		return nil, fmt.Errorf("keyword needs a string")
	})
	def("name", func(_ *Interp, a []any) (any, error) {
		if err := nargs("name", a, 1, 1); err != nil {
			return nil, err
		}
		switch x := a[0].(type) {
		case Keyword:
			s := string(x)
			if i := strings.LastIndex(s, "/"); i >= 0 {
				s = s[i+1:]
			}
			return s, nil
		case string:
			return x, nil
		case Symbol:
			return x.Name, nil
		}
		return nil, fmt.Errorf("name needs a keyword or string")
	})
	def("subs", func(_ *Interp, a []any) (any, error) {
		if err := nargs("subs", a, 2, 3); err != nil {
			return nil, err
		}
		s, err := str("subs", a[0])
		if err != nil {
			return nil, err
		}
		r := []rune(s)
		start, err := toInt("subs", a[1])
		if err != nil {
			return nil, err
		}
		end := int64(len(r))
		if len(a) == 3 {
			if end, err = toInt("subs", a[2]); err != nil {
				return nil, err
			}
		}
		if start < 0 || end > int64(len(r)) || start > end {
			return nil, fmt.Errorf("subs range %d to %d is outside a string of %d", start, end, len(r))
		}
		return string(r[start:end]), nil
	})
	def("list", func(_ *Interp, a []any) (any, error) { return listOf(append([]any(nil), a...)), nil })
	def("vector", func(_ *Interp, a []any) (any, error) { return append(Vector(nil), a...), nil })
	def("vec", func(_ *Interp, a []any) (any, error) {
		if err := nargs("vec", a, 1, 1); err != nil {
			return nil, err
		}
		xs, err := items("vec", a[0])
		return append(Vector{}, xs...), err
	})
	def("hash-map", func(_ *Interp, a []any) (any, error) {
		if len(a)%2 != 0 {
			return nil, fmt.Errorf("hash-map needs key and value pairs")
		}
		return MapOf(a...), nil
	})
	def("hash-set", func(_ *Interp, a []any) (any, error) { return NewSet(a...), nil })
	def("set", func(_ *Interp, a []any) (any, error) {
		if err := nargs("set", a, 1, 1); err != nil {
			return nil, err
		}
		xs, err := items("set", a[0])
		return NewSet(xs...), err
	})
	def("seq", func(_ *Interp, a []any) (any, error) {
		if err := nargs("seq", a, 1, 1); err != nil {
			return nil, err
		}
		xs, err := items("seq", a[0])
		if err != nil || len(xs) == 0 {
			return nil, err
		}
		return listOf(append([]any(nil), xs...)), nil
	})
	def("first", func(_ *Interp, a []any) (any, error) {
		if err := nargs("first", a, 1, 1); err != nil {
			return nil, err
		}
		xs, err := items("first", a[0])
		if err != nil || len(xs) == 0 {
			return nil, err
		}
		return xs[0], nil
	})
	def("second", func(_ *Interp, a []any) (any, error) {
		if err := nargs("second", a, 1, 1); err != nil {
			return nil, err
		}
		xs, err := items("second", a[0])
		if err != nil || len(xs) < 2 {
			return nil, err
		}
		return xs[1], nil
	})
	def("last", func(_ *Interp, a []any) (any, error) {
		if err := nargs("last", a, 1, 1); err != nil {
			return nil, err
		}
		xs, err := items("last", a[0])
		if err != nil || len(xs) == 0 {
			return nil, err
		}
		return xs[len(xs)-1], nil
	})
	def("rest", func(_ *Interp, a []any) (any, error) {
		if err := nargs("rest", a, 1, 1); err != nil {
			return nil, err
		}
		xs, err := items("rest", a[0])
		if err != nil || len(xs) == 0 {
			return listOf(nil), err
		}
		return listOf(append([]any(nil), xs[1:]...)), nil
	})
	def("next", func(_ *Interp, a []any) (any, error) {
		if err := nargs("next", a, 1, 1); err != nil {
			return nil, err
		}
		xs, err := items("next", a[0])
		if err != nil || len(xs) < 2 {
			return nil, err
		}
		return listOf(append([]any(nil), xs[1:]...)), nil
	})
	def("butlast", func(_ *Interp, a []any) (any, error) {
		if err := nargs("butlast", a, 1, 1); err != nil {
			return nil, err
		}
		xs, err := items("butlast", a[0])
		if err != nil || len(xs) < 2 {
			return nil, err
		}
		return listOf(append([]any(nil), xs[:len(xs)-1]...)), nil
	})
	def("nth", func(_ *Interp, a []any) (any, error) {
		if err := nargs("nth", a, 2, 3); err != nil {
			return nil, err
		}
		xs, err := items("nth", a[0])
		if err != nil {
			return nil, err
		}
		i, err := toInt("nth", a[1])
		if err != nil {
			return nil, err
		}
		if i < 0 || int(i) >= len(xs) {
			if len(a) == 3 {
				return a[2], nil
			}
			return nil, fmt.Errorf("nth index %d is out of range for %d items", i, len(xs))
		}
		return xs[i], nil
	})
	def("cons", func(_ *Interp, a []any) (any, error) {
		if err := nargs("cons", a, 2, 2); err != nil {
			return nil, err
		}
		xs, err := items("cons", a[1])
		if err != nil {
			return nil, err
		}
		out := append([]any{a[0]}, xs...)
		return listOf(out), checkSize(len(out))
	})
	def("conj", func(_ *Interp, a []any) (any, error) {
		if err := nargs("conj", a, 1, -1); err != nil {
			return nil, err
		}
		return conj(a[0], a[1:]...)
	})
	def("disj", func(_ *Interp, a []any) (any, error) {
		if err := nargs("disj", a, 1, -1); err != nil {
			return nil, err
		}
		if a[0] == nil {
			return nil, nil
		}
		s, ok := a[0].(*Set)
		if !ok {
			return nil, fmt.Errorf("disj needs a set, got a %s", TypeName(a[0]))
		}
		out := NewSet()
		for _, x := range s.keys {
			drop := false
			for _, y := range a[1:] {
				if Equal(x, y) {
					drop = true
					break
				}
			}
			if !drop {
				out.add(x)
			}
		}
		return out, nil
	})
	def("concat", func(_ *Interp, a []any) (any, error) {
		var out []any
		for _, x := range a {
			xs, err := items("concat", x)
			if err != nil {
				return nil, err
			}
			out = append(out, xs...)
			if err := checkSize(len(out)); err != nil {
				return nil, err
			}
		}
		return listOf(out), nil
	})
	def("into", func(_ *Interp, a []any) (any, error) {
		if err := nargs("into", a, 2, 2); err != nil {
			return nil, err
		}
		xs, err := items("into", a[1])
		if err != nil {
			return nil, err
		}
		return conj(a[0], xs...)
	})
	def("empty", func(_ *Interp, a []any) (any, error) {
		if err := nargs("empty", a, 1, 1); err != nil {
			return nil, err
		}
		switch a[0].(type) {
		case Vector:
			return Vector{}, nil
		case *Map:
			return NewMap(), nil
		case *Set:
			return NewSet(), nil
		case *List:
			return listOf(nil), nil
		}
		return nil, nil
	})
	def("get", func(_ *Interp, a []any) (any, error) {
		if err := nargs("get", a, 2, 3); err != nil {
			return nil, err
		}
		v, ok := get(a[0], a[1])
		if !ok && len(a) == 3 {
			return a[2], nil
		}
		return v, nil
	})
	def("get-in", func(_ *Interp, a []any) (any, error) {
		if err := nargs("get-in", a, 2, 3); err != nil {
			return nil, err
		}
		path, err := items("get-in", a[1])
		if err != nil {
			return nil, err
		}
		cur := a[0]
		for _, k := range path {
			v, ok := get(cur, k)
			if !ok {
				if len(a) == 3 {
					return a[2], nil
				}
				return nil, nil
			}
			cur = v
		}
		return cur, nil
	})
	def("contains?", func(_ *Interp, a []any) (any, error) {
		if err := nargs("contains?", a, 2, 2); err != nil {
			return nil, err
		}
		_, ok := get(a[0], a[1])
		return ok, nil
	})
	def("assoc", func(_ *Interp, a []any) (any, error) {
		if len(a) < 3 || len(a)%2 != 1 {
			return nil, fmt.Errorf("assoc needs a map and key value pairs")
		}
		m := a[0]
		for i := 1; i < len(a); i += 2 {
			var err error
			if m, err = assoc(m, a[i], a[i+1]); err != nil {
				return nil, err
			}
		}
		return m, nil
	})
	def("assoc-in", func(_ *Interp, a []any) (any, error) {
		if err := nargs("assoc-in", a, 3, 3); err != nil {
			return nil, err
		}
		path, err := items("assoc-in", a[1])
		if err != nil {
			return nil, err
		}
		return assocIn(a[0], path, a[2])
	})
	def("dissoc", func(_ *Interp, a []any) (any, error) {
		if err := nargs("dissoc", a, 1, -1); err != nil {
			return nil, err
		}
		if a[0] == nil {
			return nil, nil
		}
		m, ok := a[0].(*Map)
		if !ok {
			return nil, fmt.Errorf("dissoc needs a map")
		}
		for _, k := range a[1:] {
			m = m.Dissoc(k)
		}
		return m, nil
	})
	def("update", func(in *Interp, a []any) (any, error) {
		if err := nargs("update", a, 3, -1); err != nil {
			return nil, err
		}
		cur, _ := get(a[0], a[1])
		v, err := in.call(a[2], append([]any{cur}, a[3:]...)...)
		if err != nil {
			return nil, err
		}
		return assoc(a[0], a[1], v)
	})
	def("update-in", func(in *Interp, a []any) (any, error) {
		if err := nargs("update-in", a, 3, -1); err != nil {
			return nil, err
		}
		path, err := items("update-in", a[1])
		if err != nil {
			return nil, err
		}
		cur := a[0]
		for _, k := range path {
			cur, _ = get(cur, k)
		}
		v, err := in.call(a[2], append([]any{cur}, a[3:]...)...)
		if err != nil {
			return nil, err
		}
		return assocIn(a[0], path, v)
	})
	def("merge", func(_ *Interp, a []any) (any, error) {
		var out *Map
		for _, x := range a {
			if x == nil {
				continue
			}
			m, ok := x.(*Map)
			if !ok {
				return nil, fmt.Errorf("merge needs maps, got a %s", TypeName(x))
			}
			if out == nil {
				out = m.clone()
				continue
			}
			for _, k := range m.keys {
				v, _ := m.Get(k)
				out.set(k, v)
			}
		}
		if out == nil {
			return nil, nil
		}
		return out, checkSize(out.Len())
	})
	def("keys", func(_ *Interp, a []any) (any, error) {
		if err := nargs("keys", a, 1, 1); err != nil {
			return nil, err
		}
		m, ok := a[0].(*Map)
		if !ok {
			if a[0] == nil {
				return nil, nil
			}
			return nil, fmt.Errorf("keys needs a map")
		}
		if m.Len() == 0 {
			return nil, nil
		}
		return listOf(append([]any(nil), m.keys...)), nil
	})
	def("vals", func(_ *Interp, a []any) (any, error) {
		if err := nargs("vals", a, 1, 1); err != nil {
			return nil, err
		}
		m, ok := a[0].(*Map)
		if !ok {
			if a[0] == nil {
				return nil, nil
			}
			return nil, fmt.Errorf("vals needs a map")
		}
		if m.Len() == 0 {
			return nil, nil
		}
		out := make([]any, 0, m.Len())
		for _, k := range m.keys {
			v, _ := m.Get(k)
			out = append(out, v)
		}
		return listOf(out), nil
	})
	def("select-keys", func(_ *Interp, a []any) (any, error) {
		if err := nargs("select-keys", a, 2, 2); err != nil {
			return nil, err
		}
		ks, err := items("select-keys", a[1])
		if err != nil {
			return nil, err
		}
		out := NewMap()
		for _, k := range ks {
			if v, ok := get(a[0], k); ok {
				out.set(k, v)
			}
		}
		return out, nil
	})
	def("zipmap", func(_ *Interp, a []any) (any, error) {
		if err := nargs("zipmap", a, 2, 2); err != nil {
			return nil, err
		}
		ks, err := items("zipmap", a[0])
		if err != nil {
			return nil, err
		}
		vs, err := items("zipmap", a[1])
		if err != nil {
			return nil, err
		}
		out := NewMap()
		for i := 0; i < len(ks) && i < len(vs); i++ {
			out.set(ks[i], vs[i])
		}
		return out, nil
	})
	seqFn := func(name string, f func(in *Interp, fn any, xs []any) (any, error)) {
		def(name, func(in *Interp, a []any) (any, error) {
			if err := nargs(name, a, 2, 2); err != nil {
				return nil, err
			}
			xs, err := items(name, a[1])
			if err != nil {
				return nil, err
			}
			return f(in, a[0], xs)
		})
	}
	mapItems := func(in *Interp, f any, xs []any) ([]any, error) {
		out := make([]any, len(xs))
		for i, x := range xs {
			v, err := in.call(f, x)
			if err != nil {
				return nil, err
			}
			out[i] = v
		}
		return out, nil
	}
	def("map", func(in *Interp, a []any) (any, error) {
		if err := nargs("map", a, 2, -1); err != nil {
			return nil, err
		}
		if len(a) == 2 {
			xs, err := items("map", a[1])
			if err != nil {
				return nil, err
			}
			out, err := mapItems(in, a[0], xs)
			return listOf(out), err
		}
		var colls [][]any
		n := -1
		for _, c := range a[1:] {
			xs, err := items("map", c)
			if err != nil {
				return nil, err
			}
			colls = append(colls, xs)
			if n < 0 || len(xs) < n {
				n = len(xs)
			}
		}
		out := make([]any, n)
		for i := range n {
			args := make([]any, len(colls))
			for j := range colls {
				args[j] = colls[j][i]
			}
			v, err := in.call(a[0], args...)
			if err != nil {
				return nil, err
			}
			out[i] = v
		}
		return listOf(out), nil
	})
	seqFn("mapv", func(in *Interp, f any, xs []any) (any, error) {
		out, err := mapItems(in, f, xs)
		return Vector(out), err
	})
	seqFn("map-indexed", func(in *Interp, f any, xs []any) (any, error) {
		out := make([]any, len(xs))
		for i, x := range xs {
			v, err := in.call(f, int64(i), x)
			if err != nil {
				return nil, err
			}
			out[i] = v
		}
		return listOf(out), nil
	})
	seqFn("mapcat", func(in *Interp, f any, xs []any) (any, error) {
		var out []any
		for _, x := range xs {
			v, err := in.call(f, x)
			if err != nil {
				return nil, err
			}
			ys, err := items("mapcat", v)
			if err != nil {
				return nil, err
			}
			out = append(out, ys...)
			if err := checkSize(len(out)); err != nil {
				return nil, err
			}
		}
		return listOf(out), nil
	})
	keep := func(name string, want bool, vec bool) {
		seqFn(name, func(in *Interp, f any, xs []any) (any, error) {
			var out []any
			for _, x := range xs {
				ok, err := in.pred(f, x)
				if err != nil {
					return nil, err
				}
				if ok == want {
					out = append(out, x)
				}
			}
			if vec {
				return append(Vector{}, out...), nil
			}
			return listOf(out), nil
		})
	}
	keep("filter", true, false)
	keep("filterv", true, true)
	keep("remove", false, false)
	seqFn("keep", func(in *Interp, f any, xs []any) (any, error) {
		var out []any
		for _, x := range xs {
			v, err := in.call(f, x)
			if err != nil {
				return nil, err
			}
			if v != nil {
				out = append(out, v)
			}
		}
		return listOf(out), nil
	})
	seqFn("some", func(in *Interp, f any, xs []any) (any, error) {
		for _, x := range xs {
			v, err := in.call(f, x)
			if err != nil || Truthy(v) {
				return v, err
			}
		}
		return nil, nil
	})
	seqFn("every?", func(in *Interp, f any, xs []any) (any, error) {
		for _, x := range xs {
			ok, err := in.pred(f, x)
			if err != nil || !ok {
				return false, err
			}
		}
		return true, nil
	})
	seqFn("not-any?", func(in *Interp, f any, xs []any) (any, error) {
		for _, x := range xs {
			ok, err := in.pred(f, x)
			if err != nil || ok {
				return false, err
			}
		}
		return true, nil
	})
	seqFn("take-while", func(in *Interp, f any, xs []any) (any, error) {
		for i, x := range xs {
			ok, err := in.pred(f, x)
			if err != nil {
				return nil, err
			}
			if !ok {
				return listOf(append([]any(nil), xs[:i]...)), nil
			}
		}
		return listOf(append([]any(nil), xs...)), nil
	})
	seqFn("drop-while", func(in *Interp, f any, xs []any) (any, error) {
		for i, x := range xs {
			ok, err := in.pred(f, x)
			if err != nil {
				return nil, err
			}
			if !ok {
				return listOf(append([]any(nil), xs[i:]...)), nil
			}
		}
		return listOf(nil), nil
	})
	seqFn("group-by", func(in *Interp, f any, xs []any) (any, error) {
		out := NewMap()
		for _, x := range xs {
			k, err := in.call(f, x)
			if err != nil {
				return nil, err
			}
			cur, _ := out.Get(k)
			v, _ := cur.(Vector)
			out.set(k, append(v, x))
		}
		return out, nil
	})
	seqFn("sort-by", func(in *Interp, f any, xs []any) (any, error) {
		out := append([]any(nil), xs...)
		err := sortItems(out, func(x any) (any, error) { return in.call(f, x) }, nil)
		return listOf(out), err
	})
	def("sort", func(in *Interp, a []any) (any, error) {
		if err := nargs("sort", a, 1, 2); err != nil {
			return nil, err
		}
		xs, err := items("sort", a[len(a)-1])
		if err != nil {
			return nil, err
		}
		out := append([]any(nil), xs...)
		var less func(a, b any) (bool, error)
		if len(a) == 2 {
			cmpFn := a[0]
			less = func(x, y any) (bool, error) {
				v, err := in.call(cmpFn, x, y)
				if err != nil {
					return false, err
				}
				if n, ok := v.(int64); ok {
					return n < 0, nil
				}
				return Truthy(v), nil
			}
		}
		err = sortItems(out, nil, less)
		return listOf(out), err
	})
	def("reduce", func(in *Interp, a []any) (any, error) {
		if err := nargs("reduce", a, 2, 3); err != nil {
			return nil, err
		}
		xs, err := items("reduce", a[len(a)-1])
		if err != nil {
			return nil, err
		}
		var acc any
		if len(a) == 3 {
			acc = a[1]
		} else {
			if len(xs) == 0 {
				return in.call(a[0])
			}
			acc, xs = xs[0], xs[1:]
		}
		for _, x := range xs {
			if acc, err = in.call(a[0], acc, x); err != nil {
				return nil, err
			}
		}
		return acc, nil
	})
	def("apply", func(in *Interp, a []any) (any, error) {
		if err := nargs("apply", a, 2, -1); err != nil {
			return nil, err
		}
		last, err := items("apply", a[len(a)-1])
		if err != nil {
			return nil, err
		}
		args := append(append([]any(nil), a[1:len(a)-1]...), last...)
		return in.call(a[0], args...)
	})
	def("range", func(in *Interp, a []any) (any, error) {
		if err := nargs("range", a, 1, 3); err != nil {
			return nil, err
		}
		var start, end, step int64 = 0, 0, 1
		var err error
		switch len(a) {
		case 1:
			end, err = toInt("range", a[0])
		default:
			if start, err = toInt("range", a[0]); err == nil {
				end, err = toInt("range", a[1])
			}
			if err == nil && len(a) == 3 {
				step, err = toInt("range", a[2])
			}
		}
		if err != nil {
			return nil, err
		}
		if step == 0 {
			return nil, fmt.Errorf("range step cannot be 0")
		}
		n := (end - start + step - sign(step)) / step
		if n < 0 {
			n = 0
		}
		if err := checkSize(int(min(n, MaxItems+1))); err != nil {
			return nil, err
		}
		if err := in.Charge(int(n)); err != nil {
			return nil, err
		}
		out := make([]any, 0, n)
		for i := start; step > 0 && i < end || step < 0 && i > end; i += step {
			out = append(out, i)
		}
		return listOf(out), nil
	})
	def("take", func(_ *Interp, a []any) (any, error) {
		if err := nargs("take", a, 2, 2); err != nil {
			return nil, err
		}
		n, err := toInt("take", a[0])
		if err != nil {
			return nil, err
		}
		xs, err := items("take", a[1])
		if err != nil {
			return nil, err
		}
		n = max(0, min(n, int64(len(xs))))
		return listOf(append([]any(nil), xs[:n]...)), nil
	})
	def("drop", func(_ *Interp, a []any) (any, error) {
		if err := nargs("drop", a, 2, 2); err != nil {
			return nil, err
		}
		n, err := toInt("drop", a[0])
		if err != nil {
			return nil, err
		}
		xs, err := items("drop", a[1])
		if err != nil {
			return nil, err
		}
		n = max(0, min(n, int64(len(xs))))
		return listOf(append([]any(nil), xs[n:]...)), nil
	})
	def("reverse", func(_ *Interp, a []any) (any, error) {
		if err := nargs("reverse", a, 1, 1); err != nil {
			return nil, err
		}
		xs, err := items("reverse", a[0])
		if err != nil {
			return nil, err
		}
		out := make([]any, len(xs))
		for i, x := range xs {
			out[len(xs)-1-i] = x
		}
		return listOf(out), nil
	})
	def("distinct", func(_ *Interp, a []any) (any, error) {
		if err := nargs("distinct", a, 1, 1); err != nil {
			return nil, err
		}
		xs, err := items("distinct", a[0])
		if err != nil {
			return nil, err
		}
		return listOf(NewSet(xs...).keys), nil
	})
	def("frequencies", func(_ *Interp, a []any) (any, error) {
		if err := nargs("frequencies", a, 1, 1); err != nil {
			return nil, err
		}
		xs, err := items("frequencies", a[0])
		if err != nil {
			return nil, err
		}
		out := NewMap()
		for _, x := range xs {
			n, _ := out.Get(x)
			c, _ := n.(int64)
			out.set(x, c+1)
		}
		return out, nil
	})
	def("interpose", func(_ *Interp, a []any) (any, error) {
		if err := nargs("interpose", a, 2, 2); err != nil {
			return nil, err
		}
		xs, err := items("interpose", a[1])
		if err != nil {
			return nil, err
		}
		var out []any
		for i, x := range xs {
			if i > 0 {
				out = append(out, a[0])
			}
			out = append(out, x)
		}
		return listOf(out), nil
	})
	def("partition", func(_ *Interp, a []any) (any, error) {
		if err := nargs("partition", a, 2, 2); err != nil {
			return nil, err
		}
		n, err := toInt("partition", a[0])
		if err != nil || n <= 0 {
			return nil, fmt.Errorf("partition needs a positive size")
		}
		xs, err := items("partition", a[1])
		if err != nil {
			return nil, err
		}
		var out []any
		for i := 0; i+int(n) <= len(xs); i += int(n) {
			out = append(out, listOf(append([]any(nil), xs[i:i+int(n)]...)))
		}
		return listOf(out), nil
	})
	def("identity", func(_ *Interp, a []any) (any, error) {
		if err := nargs("identity", a, 1, 1); err != nil {
			return nil, err
		}
		return a[0], nil
	})
	def("constantly", func(_ *Interp, a []any) (any, error) {
		if err := nargs("constantly", a, 1, 1); err != nil {
			return nil, err
		}
		v := a[0]
		return &Builtin{Name: "constantly", F: func(*Interp, []any) (any, error) { return v, nil }}, nil
	})
	def("partial", func(_ *Interp, a []any) (any, error) {
		if err := nargs("partial", a, 1, -1); err != nil {
			return nil, err
		}
		f, pre := a[0], append([]any(nil), a[1:]...)
		return &Builtin{Name: "partial", F: func(in *Interp, rest []any) (any, error) {
			return in.call(f, append(append([]any(nil), pre...), rest...)...)
		}}, nil
	})
	def("comp", func(_ *Interp, a []any) (any, error) {
		fs := append([]any(nil), a...)
		return &Builtin{Name: "comp", F: func(in *Interp, args []any) (any, error) {
			if len(fs) == 0 {
				if len(args) == 1 {
					return args[0], nil
				}
				return nil, fmt.Errorf("comp of nothing takes one argument")
			}
			v, err := in.call(fs[len(fs)-1], args...)
			for i := len(fs) - 2; i >= 0 && err == nil; i-- {
				v, err = in.call(fs[i], v)
			}
			return v, err
		}}, nil
	})
	def("juxt", func(_ *Interp, a []any) (any, error) {
		fs := append([]any(nil), a...)
		return &Builtin{Name: "juxt", F: func(in *Interp, args []any) (any, error) {
			out := make(Vector, len(fs))
			for i, f := range fs {
				v, err := in.call(f, args...)
				if err != nil {
					return nil, err
				}
				out[i] = v
			}
			return out, nil
		}}, nil
	})
	def("atom", func(_ *Interp, a []any) (any, error) {
		if err := nargs("atom", a, 1, 1); err != nil {
			return nil, err
		}
		return &Atom{a[0]}, nil
	})
	def("deref", func(_ *Interp, a []any) (any, error) {
		if err := nargs("deref", a, 1, 1); err != nil {
			return nil, err
		}
		at, ok := a[0].(*Atom)
		if !ok {
			return nil, fmt.Errorf("deref needs an atom")
		}
		return at.Val, nil
	})
	def("reset!", func(_ *Interp, a []any) (any, error) {
		if err := nargs("reset!", a, 2, 2); err != nil {
			return nil, err
		}
		at, ok := a[0].(*Atom)
		if !ok {
			return nil, fmt.Errorf("reset! needs an atom")
		}
		at.Val = a[1]
		return a[1], nil
	})
	def("swap!", func(in *Interp, a []any) (any, error) {
		if err := nargs("swap!", a, 2, -1); err != nil {
			return nil, err
		}
		at, ok := a[0].(*Atom)
		if !ok {
			return nil, fmt.Errorf("swap! needs an atom")
		}
		v, err := in.call(a[1], append([]any{at.Val}, a[2:]...)...)
		if err != nil {
			return nil, err
		}
		at.Val = v
		return v, nil
	})
	def("ex-info", func(_ *Interp, a []any) (any, error) {
		if err := nargs("ex-info", a, 1, 2); err != nil {
			return nil, err
		}
		var data any
		if len(a) == 2 {
			data = a[1]
		}
		return MapOf(Keyword("message"), Str(a[0]), Keyword("data"), data), nil
	})
	def("throw", func(_ *Interp, a []any) (any, error) {
		if err := nargs("throw", a, 1, 1); err != nil {
			return nil, err
		}
		if m, ok := a[0].(*Map); ok {
			msg, _ := m.Get(Keyword("message"))
			data, _ := m.Get(Keyword("data"))
			return nil, &Error{Msg: Str(msg), Data: data}
		}
		return nil, &Error{Msg: Str(a[0])}
	})
	installStrings(in)
}

func sign(n int64) int64 {
	if n < 0 {
		return -1
	}
	return 1
}

func installStrings(in *Interp) {
	def := in.DefFn
	s1 := func(name string, f func(string) any) {
		def(name, func(_ *Interp, a []any) (any, error) {
			if err := nargs(name, a, 1, 1); err != nil {
				return nil, err
			}
			s, err := str(name, a[0])
			if err != nil {
				return nil, err
			}
			return f(s), nil
		})
	}
	s2 := func(name string, f func(a, b string) any) {
		def(name, func(_ *Interp, a []any) (any, error) {
			if err := nargs(name, a, 2, 2); err != nil {
				return nil, err
			}
			x, err := str(name, a[0])
			if err != nil {
				return nil, err
			}
			y, err := str(name, a[1])
			if err != nil {
				return nil, err
			}
			return f(x, y), nil
		})
	}
	s1("str/lower-case", func(s string) any { return strings.ToLower(s) })
	s1("str/upper-case", func(s string) any { return strings.ToUpper(s) })
	s1("str/trim", func(s string) any { return strings.TrimSpace(s) })
	s1("str/blank?", func(s string) any { return strings.TrimSpace(s) == "" })
	s1("str/split-lines", func(s string) any {
		var out []any
		for _, l := range strings.Split(s, "\n") {
			out = append(out, strings.TrimSuffix(l, "\r"))
		}
		return Vector(out)
	})
	s2("str/includes?", func(a, b string) any { return strings.Contains(a, b) })
	s2("str/starts-with?", func(a, b string) any { return strings.HasPrefix(a, b) })
	s2("str/ends-with?", func(a, b string) any { return strings.HasSuffix(a, b) })
	s2("str/index-of", func(a, b string) any {
		i := strings.Index(a, b)
		if i < 0 {
			return nil
		}
		return int64(len([]rune(a[:i])))
	})
	def("str/join", func(_ *Interp, a []any) (any, error) {
		if err := nargs("str/join", a, 1, 2); err != nil {
			return nil, err
		}
		sep := ""
		if len(a) == 2 {
			sep = Str(a[0])
		}
		xs, err := items("str/join", a[len(a)-1])
		if err != nil {
			return nil, err
		}
		parts := make([]string, len(xs))
		for i, x := range xs {
			parts[i] = Str(x)
		}
		return checkString(strings.Join(parts, sep))
	})
	def("str/split", func(_ *Interp, a []any) (any, error) {
		if err := nargs("str/split", a, 2, 2); err != nil {
			return nil, err
		}
		s, err := str("str/split", a[0])
		if err != nil {
			return nil, err
		}
		var parts []string
		switch sep := a[1].(type) {
		case string:
			parts = strings.Split(s, sep)
		case *Regex:
			parts = sep.Re.Split(s, -1)
		default:
			return nil, fmt.Errorf("str/split needs a string or regex separator")
		}
		out := make(Vector, len(parts))
		for i, p := range parts {
			out[i] = p
		}
		return out, nil
	})
	def("str/replace", func(_ *Interp, a []any) (any, error) {
		if err := nargs("str/replace", a, 3, 3); err != nil {
			return nil, err
		}
		s, err := str("str/replace", a[0])
		if err != nil {
			return nil, err
		}
		to, err := str("str/replace", a[2])
		if err != nil {
			return nil, err
		}
		switch from := a[1].(type) {
		case string:
			return checkString(strings.ReplaceAll(s, from, to))
		case *Regex:
			return checkString(from.Re.ReplaceAllString(s, to))
		}
		return nil, fmt.Errorf("str/replace needs a string or regex to match")
	})
	def("re-pattern", func(_ *Interp, a []any) (any, error) {
		if err := nargs("re-pattern", a, 1, 1); err != nil {
			return nil, err
		}
		s, err := str("re-pattern", a[0])
		if err != nil {
			return nil, err
		}
		re, err := regexp.Compile(s)
		if err != nil {
			return nil, fmt.Errorf("bad regex: %v", err)
		}
		return &Regex{re}, nil
	})
	match := func(m []string) any {
		if m == nil {
			return nil
		}
		if len(m) == 1 {
			return m[0]
		}
		out := make(Vector, len(m))
		for i, x := range m {
			out[i] = x
		}
		return out
	}
	reArgs := func(name string, a []any) (*Regex, string, error) {
		if err := nargs(name, a, 2, 2); err != nil {
			return nil, "", err
		}
		re, ok := a[0].(*Regex)
		if !ok {
			return nil, "", fmt.Errorf("%s needs a regex first", name)
		}
		if a[1] == nil {
			return re, "", nil
		}
		s, err := str(name, a[1])
		return re, s, err
	}
	def("re-find", func(_ *Interp, a []any) (any, error) {
		re, s, err := reArgs("re-find", a)
		if err != nil {
			return nil, err
		}
		return match(re.Re.FindStringSubmatch(s)), nil
	})
	def("re-matches", func(_ *Interp, a []any) (any, error) {
		re, s, err := reArgs("re-matches", a)
		if err != nil {
			return nil, err
		}
		m := re.Re.FindStringSubmatchIndex(s)
		if m == nil || m[0] != 0 || m[1] != len(s) {
			return nil, nil
		}
		return match(re.Re.FindStringSubmatch(s)), nil
	})
	def("re-seq", func(_ *Interp, a []any) (any, error) {
		re, s, err := reArgs("re-seq", a)
		if err != nil {
			return nil, err
		}
		var out []any
		for _, m := range re.Re.FindAllStringSubmatch(s, MaxItems) {
			out = append(out, match(m))
		}
		return listOf(out), nil
	})
}
