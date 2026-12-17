package lisp

import (
	"strconv"
	"strings"
)

func Str(v any) string {
	switch x := v.(type) {
	case nil:
		return ""
	case string:
		return x
	}
	return Pr(v)
}

func Pr(v any) string {
	var b strings.Builder
	pr(&b, v)
	return b.String()
}

func pr(b *strings.Builder, v any) {
	switch x := v.(type) {
	case nil:
		b.WriteString("nil")
	case bool:
		b.WriteString(strconv.FormatBool(x))
	case int64:
		b.WriteString(strconv.FormatInt(x, 10))
	case float64:
		s := strconv.FormatFloat(x, 'f', -1, 64)
		if !strings.ContainsAny(s, ".eEnN") {
			s += ".0"
		}
		b.WriteString(s)
	case string:
		b.WriteString(strconv.Quote(x))
	case Keyword:
		b.WriteString(":" + string(x))
	case Symbol:
		b.WriteString(x.Name)
	case *List:
		prSeq(b, "(", ")", x.Items)
	case Vector:
		prSeq(b, "[", "]", x)
	case *Set:
		prSeq(b, "#{", "}", x.keys)
	case *Map:
		b.WriteString("{")
		for i, k := range x.keys {
			if i > 0 {
				b.WriteString(", ")
			}
			pr(b, k)
			b.WriteString(" ")
			val, _ := x.Get(k)
			pr(b, val)
		}
		b.WriteString("}")
	case *mapLit:
		prSeq(b, "{", "}", x.items)
	case *setLit:
		prSeq(b, "#{", "}", x.items)
	case *Fn:
		if x.Name != "" {
			b.WriteString("#<fn " + x.Name + ">")
		} else {
			b.WriteString("#<fn>")
		}
	case *Builtin:
		b.WriteString("#<fn " + x.Name + ">")
	case *Regex:
		b.WriteString(`#"` + x.Re.String() + `"`)
	case *Atom:
		b.WriteString("#<atom ")
		pr(b, x.Val)
		b.WriteString(">")
	default:
		if s, ok := v.(interface{ String() string }); ok {
			b.WriteString(s.String())
			return
		}
		b.WriteString("#<" + TypeName(v) + ">")
	}
}

func prSeq(b *strings.Builder, open, close string, items []any) {
	b.WriteString(open)
	for i, it := range items {
		if i > 0 {
			b.WriteString(" ")
		}
		pr(b, it)
	}
	b.WriteString(close)
}
