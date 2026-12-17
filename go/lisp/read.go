package lisp

import (
	"fmt"
	"regexp"
	"strconv"
	"strings"
	"unicode"
)

type reader struct {
	src       []rune
	i         int
	line, col int
	file      string
	fnArgs    *fnLitArgs
}

type fnLitArgs struct{ rest bool }

func Read(file, src string) ([]any, error) {
	r := &reader{src: []rune(src), line: 1, col: 1, file: file}
	var out []any
	for {
		r.skip()
		if r.eof() {
			return out, nil
		}
		f, err := r.form()
		if err != nil {
			return nil, err
		}
		if f != discard {
			out = append(out, f)
		}
	}
}

type discardT struct{}

var discard = discardT{}

func (r *reader) eof() bool { return r.i >= len(r.src) }

func (r *reader) peek() rune {
	if r.eof() {
		return 0
	}
	return r.src[r.i]
}

func (r *reader) next() rune {
	c := r.src[r.i]
	r.i++
	if c == '\n' {
		r.line++
		r.col = 1
	} else {
		r.col++
	}
	return c
}

func (r *reader) pos() Pos { return Pos{r.file, r.line, r.col} }

func (r *reader) errAt(p Pos, format string, args ...any) error {
	return &Error{Msg: fmt.Sprintf(format, args...), Pos: p}
}

func (r *reader) skip() {
	for !r.eof() {
		c := r.peek()
		switch {
		case c == ';':
			for !r.eof() && r.peek() != '\n' {
				r.next()
			}
		case c == ',' || unicode.IsSpace(c):
			r.next()
		default:
			return
		}
	}
}

func delimiter(c rune) bool {
	return unicode.IsSpace(c) || strings.ContainsRune("()[]{}\",;", c)
}

func (r *reader) form() (any, error) {
	p := r.pos()
	c := r.next()
	switch c {
	case '(':
		items, err := r.until(')', p)
		if err != nil {
			return nil, err
		}
		return &List{Items: items, Pos: p}, nil
	case '[':
		items, err := r.until(']', p)
		if err != nil {
			return nil, err
		}
		return Vector(items), nil
	case '{':
		items, err := r.until('}', p)
		if err != nil {
			return nil, err
		}
		if len(items)%2 != 0 {
			return nil, r.errAt(p, "a map literal needs an even number of forms")
		}
		return &mapLit{items: items, pos: p}, nil
	case ')', ']', '}':
		return nil, r.errAt(p, "unexpected %c", c)
	case '"':
		return r.str(p)
	case '\'':
		f, err := r.quoted(p, "quote")
		return f, err
	case '@':
		return r.quoted(p, "deref")
	case '#':
		return r.dispatch(p)
	case '\\':
		return nil, r.errAt(p, "character literals are not supported; use a one-letter string")
	case '`', '~':
		return nil, r.errAt(p, "syntax quote is not supported")
	}
	r.i--
	r.col--
	return r.atom(p)
}

func (r *reader) quoted(p Pos, sym string) (any, error) {
	r.skip()
	if r.eof() {
		return nil, r.errAt(p, "nothing after %s", sym)
	}
	f, err := r.form()
	if err != nil {
		return nil, err
	}
	return &List{Items: []any{Symbol{Name: sym, Pos: p}, f}, Pos: p}, nil
}

func (r *reader) until(end rune, open Pos) ([]any, error) {
	var items []any
	for {
		r.skip()
		if r.eof() {
			return nil, r.errAt(open, "this form is not closed; expected %c", end)
		}
		if r.peek() == end {
			r.next()
			return items, nil
		}
		f, err := r.form()
		if err != nil {
			return nil, err
		}
		if f != discard {
			items = append(items, f)
		}
	}
}

func (r *reader) str(p Pos) (any, error) {
	var b strings.Builder
	for {
		if r.eof() {
			return nil, r.errAt(p, "this string is not closed")
		}
		c := r.next()
		switch c {
		case '"':
			return b.String(), nil
		case '\\':
			if r.eof() {
				return nil, r.errAt(p, "this string is not closed")
			}
			e := r.next()
			switch e {
			case 'n':
				b.WriteRune('\n')
			case 't':
				b.WriteRune('\t')
			case 'r':
				b.WriteRune('\r')
			case '"', '\\':
				b.WriteRune(e)
			case 'u':
				if r.i+4 > len(r.src) {
					return nil, r.errAt(p, "a \\u escape needs four hex digits")
				}
				n, err := strconv.ParseUint(string(r.src[r.i:r.i+4]), 16, 32)
				if err != nil {
					return nil, r.errAt(p, "a \\u escape needs four hex digits")
				}
				for range 4 {
					r.next()
				}
				b.WriteRune(rune(n))
			default:
				return nil, r.errAt(p, "unknown escape \\%c in a string", e)
			}
		default:
			b.WriteRune(c)
		}
	}
}

func (r *reader) dispatch(p Pos) (any, error) {
	if r.eof() {
		return nil, r.errAt(p, "nothing after #")
	}
	switch c := r.next(); c {
	case '_':
		r.skip()
		if r.eof() {
			return nil, r.errAt(p, "nothing after #_")
		}
		if _, err := r.form(); err != nil {
			return nil, err
		}
		return discard, nil
	case '{':
		items, err := r.until('}', p)
		if err != nil {
			return nil, err
		}
		return &setLit{items: items, pos: p}, nil
	case '"':
		s, err := r.rawRegex(p)
		if err != nil {
			return nil, err
		}
		re, err := regexp.Compile(s)
		if err != nil {
			return nil, r.errAt(p, "bad regex: %v", err)
		}
		return &Regex{re}, nil
	case '(':
		if r.fnArgs != nil {
			return nil, r.errAt(p, "#() cannot be nested")
		}
		r.fnArgs = &fnLitArgs{}
		items, err := r.until(')', p)
		args := r.fnArgs
		r.fnArgs = nil
		if err != nil {
			return nil, err
		}
		n := 0
		for _, it := range items {
			n = max(n, maxPct(it))
		}
		var params Vector
		for i := 1; i <= n; i++ {
			params = append(params, Symbol{Name: "%" + strconv.Itoa(i)})
		}
		if args.rest || hasRest(items) {
			params = append(params, Symbol{Name: "&"}, Symbol{Name: "%&"})
		}
		body := renamePct(&List{Items: items, Pos: p})
		return &List{Items: []any{Symbol{Name: "fn", Pos: p}, params, body}, Pos: p}, nil
	default:
		return nil, r.errAt(p, "unknown dispatch #%c", c)
	}
}

func (r *reader) rawRegex(p Pos) (string, error) {
	var b strings.Builder
	for {
		if r.eof() {
			return "", r.errAt(p, "this regex is not closed")
		}
		c := r.next()
		if c == '"' {
			return b.String(), nil
		}
		b.WriteRune(c)
		if c == '\\' && !r.eof() {
			b.WriteRune(r.next())
		}
	}
}

func pctIndex(name string) int {
	switch {
	case name == "%":
		return 1
	case strings.HasPrefix(name, "%") && name != "%&":
		n, err := strconv.Atoi(name[1:])
		if err == nil && n > 0 {
			return n
		}
	}
	return 0
}

func maxPct(f any) int {
	switch x := f.(type) {
	case Symbol:
		return pctIndex(x.Name)
	case *List:
		n := 0
		for _, it := range x.Items {
			n = max(n, maxPct(it))
		}
		return n
	case Vector:
		n := 0
		for _, it := range x {
			n = max(n, maxPct(it))
		}
		return n
	case *mapLit:
		n := 0
		for _, it := range x.items {
			n = max(n, maxPct(it))
		}
		return n
	case *setLit:
		n := 0
		for _, it := range x.items {
			n = max(n, maxPct(it))
		}
		return n
	}
	return 0
}

func hasRest(items []any) bool {
	for _, it := range items {
		switch x := it.(type) {
		case Symbol:
			if x.Name == "%&" {
				return true
			}
		case *List:
			if hasRest(x.Items) {
				return true
			}
		case Vector:
			if hasRest(x) {
				return true
			}
		case *mapLit:
			if hasRest(x.items) {
				return true
			}
		case *setLit:
			if hasRest(x.items) {
				return true
			}
		}
	}
	return false
}

func renamePct(f any) any {
	switch x := f.(type) {
	case Symbol:
		if x.Name == "%" {
			return Symbol{Name: "%1", Pos: x.Pos}
		}
		return x
	case *List:
		out := make([]any, len(x.Items))
		for i, it := range x.Items {
			out[i] = renamePct(it)
		}
		return &List{Items: out, Pos: x.Pos}
	case Vector:
		out := make(Vector, len(x))
		for i, it := range x {
			out[i] = renamePct(it)
		}
		return out
	case *mapLit:
		out := make([]any, len(x.items))
		for i, it := range x.items {
			out[i] = renamePct(it)
		}
		return &mapLit{items: out, pos: x.pos}
	case *setLit:
		out := make([]any, len(x.items))
		for i, it := range x.items {
			out[i] = renamePct(it)
		}
		return &setLit{items: out, pos: x.pos}
	}
	return f
}

type mapLit struct {
	items []any
	pos   Pos
}

type setLit struct {
	items []any
	pos   Pos
}

func (r *reader) atom(p Pos) (any, error) {
	start := r.i
	for !r.eof() && !delimiter(r.peek()) {
		r.next()
	}
	tok := string(r.src[start:r.i])
	if tok == "" {
		return nil, r.errAt(p, "unexpected %q", string(r.peek()))
	}
	switch tok {
	case "nil":
		return nil, nil
	case "true":
		return true, nil
	case "false":
		return false, nil
	}
	if c := tok[0]; c >= '0' && c <= '9' || (c == '-' || c == '+') && len(tok) > 1 && tok[1] >= '0' && tok[1] <= '9' {
		return r.number(p, tok)
	}
	if tok[0] == ':' {
		name := strings.TrimPrefix(tok, ":")
		if name == "" || strings.HasPrefix(name, ":") {
			return nil, r.errAt(p, "bad keyword %s", tok)
		}
		return Keyword(name), nil
	}
	return Symbol{Name: tok, Pos: p}, nil
}

func (r *reader) number(p Pos, tok string) (any, error) {
	if n, err := strconv.ParseInt(tok, 10, 64); err == nil {
		return n, nil
	}
	if strings.ContainsAny(tok, ".eE") {
		if f, err := strconv.ParseFloat(tok, 64); err == nil {
			return f, nil
		}
	}
	return nil, r.errAt(p, "bad number %s", tok)
}
