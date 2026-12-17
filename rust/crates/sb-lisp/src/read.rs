//! The reader (port of `lisp/read.go`).

use std::sync::Arc;

use crate::error::{Error, LispError, Result};
use crate::eval::quote_data;
use crate::print::go_quote;
use crate::value::{List, Lit, Pos, Regex, Symbol, Value};

struct Reader {
    src: Vec<char>,
    i: usize,
    line: usize,
    col: usize,
    file: Arc<str>,
    in_fn_lit: bool,
}

/// Reads every form in `src`. Positions are 1-based lines and columns counted in characters.
pub fn read(file: &str, src: &str) -> Result<Vec<Value>, LispError> {
    let mut r = Reader { src: src.chars().collect(), i: 0, line: 1, col: 1, file: Arc::from(file), in_fn_lit: false };
    let mut out = Vec::new();
    loop {
        r.skip();
        if r.eof() {
            return Ok(out);
        }
        if let Some(f) = r.form()? {
            out.push(f);
        }
    }
}

/// Reads exactly one value as data: map and set literals become maps and sets
/// and nothing is evaluated (Go's `ReadData`).
pub fn read_data(src: &str) -> Result<Value> {
    let forms = read("data", src)?;
    if forms.len() != 1 {
        return Err(Error::Other(format!("expected one value, got {}", forms.len())));
    }
    Ok(quote_data(&forms[0]))
}

type Form = Result<Option<Value>, LispError>;

fn delimiter(c: char) -> bool {
    c.is_whitespace() || "()[]{}\",;".contains(c)
}

impl Reader {
    fn eof(&self) -> bool {
        self.i >= self.src.len()
    }

    fn peek(&self) -> char {
        if self.eof() {
            '\0'
        } else {
            self.src[self.i]
        }
    }

    fn next(&mut self) -> char {
        let c = self.src[self.i];
        self.i += 1;
        if c == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        c
    }

    fn pos(&self) -> Pos {
        Pos { file: self.file.clone(), line: self.line, col: self.col }
    }

    fn skip(&mut self) {
        while !self.eof() {
            let c = self.peek();
            if c == ';' {
                while !self.eof() && self.peek() != '\n' {
                    self.next();
                }
            } else if c == ',' || c.is_whitespace() {
                self.next();
            } else {
                return;
            }
        }
    }

    fn form(&mut self) -> Form {
        stacker::maybe_grow(64 * 1024, 1024 * 1024, || self.form_inner())
    }

    fn form_inner(&mut self) -> Form {
        let p = self.pos();
        let c = self.next();
        match c {
            '(' => {
                let items = self.until(')', &p)?;
                Ok(Some(Value::List(Arc::new(List { items, pos: p }))))
            }
            '[' => {
                let items = self.until(']', &p)?;
                Ok(Some(Value::vector(items)))
            }
            '{' => {
                let items = self.until('}', &p)?;
                if items.len() % 2 != 0 {
                    return Err(LispError::at("a map literal needs an even number of forms", p));
                }
                Ok(Some(Value::MapLit(Arc::new(Lit { items, pos: p }))))
            }
            ')' | ']' | '}' => Err(LispError::at(format!("unexpected {c}"), p)),
            '"' => self.string(p).map(Some),
            '\'' => self.quoted(p, "quote"),
            '@' => self.quoted(p, "deref"),
            '#' => self.dispatch(p),
            '\\' => Err(LispError::at("character literals are not supported; use a one-letter string", p)),
            '`' | '~' => Err(LispError::at("syntax quote is not supported", p)),
            _ => {
                self.i -= 1;
                self.col -= 1;
                self.atom(p).map(Some)
            }
        }
    }

    fn quoted(&mut self, p: Pos, sym: &str) -> Form {
        self.skip();
        if self.eof() {
            return Err(LispError::at(format!("nothing after {sym}"), p));
        }
        // Go wraps a discarded form (`'#_x`) as-is; nil is the closest value we have.
        let f = self.form()?.unwrap_or(Value::Nil);
        Ok(Some(Value::List(Arc::new(List { items: vec![Value::Symbol(Symbol::at(sym, p.clone())), f], pos: p }))))
    }

    fn until(&mut self, end: char, open: &Pos) -> Result<Vec<Value>, LispError> {
        let mut items = Vec::new();
        loop {
            self.skip();
            if self.eof() {
                return Err(LispError::at(format!("this form is not closed; expected {end}"), open.clone()));
            }
            if self.peek() == end {
                self.next();
                return Ok(items);
            }
            if let Some(f) = self.form()? {
                items.push(f);
            }
        }
    }

    fn string(&mut self, p: Pos) -> Result<Value, LispError> {
        let mut b = String::new();
        loop {
            if self.eof() {
                return Err(LispError::at("this string is not closed", p));
            }
            let c = self.next();
            match c {
                '"' => return Ok(Value::from(b)),
                '\\' => {
                    if self.eof() {
                        return Err(LispError::at("this string is not closed", p));
                    }
                    let e = self.next();
                    match e {
                        'n' => b.push('\n'),
                        't' => b.push('\t'),
                        'r' => b.push('\r'),
                        '"' | '\\' => b.push(e),
                        'u' => {
                            let bad = || LispError::at("a \\u escape needs four hex digits", p.clone());
                            if self.i + 4 > self.src.len() {
                                return Err(bad());
                            }
                            let hex: String = self.src[self.i..self.i + 4].iter().collect();
                            let n = parse_go_hex(&hex).ok_or_else(bad)?;
                            for _ in 0..4 {
                                self.next();
                            }
                            // Go writes invalid runes (surrogates) as U+FFFD.
                            b.push(char::from_u32(n).unwrap_or('\u{FFFD}'));
                        }
                        _ => return Err(LispError::at(format!("unknown escape \\{e} in a string"), p)),
                    }
                }
                _ => b.push(c),
            }
        }
    }

    fn dispatch(&mut self, p: Pos) -> Form {
        if self.eof() {
            return Err(LispError::at("nothing after #", p));
        }
        let c = self.next();
        match c {
            '_' => {
                self.skip();
                if self.eof() {
                    return Err(LispError::at("nothing after #_", p));
                }
                self.form()?;
                Ok(None)
            }
            '{' => {
                let items = self.until('}', &p)?;
                Ok(Some(Value::SetLit(Arc::new(Lit { items, pos: p }))))
            }
            '"' => {
                let s = self.raw_regex(&p)?;
                match Regex::new(&s) {
                    Ok(re) => Ok(Some(Value::Regex(Arc::new(re)))),
                    Err(e) => Err(LispError::at(format!("bad regex: {}", regex_err(&e, &s)), p)),
                }
            }
            '(' => {
                if self.in_fn_lit {
                    return Err(LispError::at("#() cannot be nested", p));
                }
                self.in_fn_lit = true;
                let items = self.until(')', &p);
                self.in_fn_lit = false;
                let items = items?;
                let n = items.iter().map(max_pct).max().unwrap_or(0);
                let mut params: Vec<Value> = (1..=n).map(|i| Value::sym(format!("%{i}"))).collect();
                if has_rest(&items) {
                    params.push(Value::sym("&"));
                    params.push(Value::sym("%&"));
                }
                let body = rename_pct(&Value::List(Arc::new(List { items, pos: p.clone() })));
                Ok(Some(Value::List(Arc::new(List {
                    items: vec![Value::Symbol(Symbol::at("fn", p.clone())), Value::vector(params), body],
                    pos: p,
                }))))
            }
            _ => Err(LispError::at(format!("unknown dispatch #{c}"), p)),
        }
    }

    fn raw_regex(&mut self, p: &Pos) -> Result<String, LispError> {
        let mut b = String::new();
        loop {
            if self.eof() {
                return Err(LispError::at("this regex is not closed", p.clone()));
            }
            let c = self.next();
            if c == '"' {
                return Ok(b);
            }
            b.push(c);
            if c == '\\' && !self.eof() {
                let n = self.next();
                b.push(n);
            }
        }
    }

    fn atom(&mut self, p: Pos) -> Result<Value, LispError> {
        let start = self.i;
        while !self.eof() && !delimiter(self.peek()) {
            self.next();
        }
        let tok: String = self.src[start..self.i].iter().collect();
        if tok.is_empty() {
            return Err(LispError::at(format!("unexpected {}", go_quote(&self.peek().to_string())), p));
        }
        match tok.as_str() {
            "nil" => return Ok(Value::Nil),
            "true" => return Ok(Value::Bool(true)),
            "false" => return Ok(Value::Bool(false)),
            _ => {}
        }
        let b = tok.as_bytes();
        let c = b[0];
        if c.is_ascii_digit() || ((c == b'-' || c == b'+') && b.len() > 1 && b[1].is_ascii_digit()) {
            return number(p, &tok);
        }
        if let Some(name) = tok.strip_prefix(':') {
            if name.is_empty() || name.starts_with(':') {
                return Err(LispError::at(format!("bad keyword {tok}"), p));
            }
            return Ok(Value::kw(name));
        }
        Ok(Value::Symbol(Symbol::at(tok, p)))
    }
}

fn parse_go_hex(s: &str) -> Option<u32> {
    // strconv.ParseUint(s, 16, 32): hex digits only (an underscore needs a base prefix).
    if s.is_empty() || !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(s, 16).ok()
}

fn number(p: Pos, tok: &str) -> Result<Value, LispError> {
    if let Ok(n) = tok.parse::<i64>() {
        return Ok(Value::Int(n));
    }
    if tok.contains(['.', 'e', 'E']) {
        if let Ok(f) = tok.parse::<f64>() {
            if f.is_finite() {
                return Ok(Value::Float(f));
            }
        }
    }
    Err(LispError::at(format!("bad number {tok}"), p))
}

/// A one-line regex error in the spirit of Go's `error parsing regexp: ...`.
pub(crate) fn regex_err(e: &regex::Error, src: &str) -> String {
    match e {
        regex::Error::Syntax(s) => {
            let what = s
                .lines()
                .rev()
                .find_map(|l| l.trim().strip_prefix("error: "))
                .unwrap_or(s.as_str())
                .to_string();
            format!("error parsing regexp: {what}: `{src}`")
        }
        other => format!("error parsing regexp: {other}: `{src}`"),
    }
}

fn pct_index(name: &str) -> usize {
    if name == "%" {
        return 1;
    }
    if let Some(rest) = name.strip_prefix('%') {
        if name != "%&" {
            // strconv.Atoi accepts a leading sign.
            if let Ok(n) = rest.parse::<i64>() {
                if n > 0 {
                    return n as usize;
                }
            }
        }
    }
    0
}

fn max_pct(f: &Value) -> usize {
    match f {
        Value::Symbol(s) => pct_index(&s.name),
        Value::List(l) => l.items.iter().map(max_pct).max().unwrap_or(0),
        Value::Vector(v) => v.iter().map(max_pct).max().unwrap_or(0),
        Value::MapLit(l) | Value::SetLit(l) => l.items.iter().map(max_pct).max().unwrap_or(0),
        _ => 0,
    }
}

fn has_rest(items: &[Value]) -> bool {
    items.iter().any(|it| match it {
        Value::Symbol(s) => &*s.name == "%&",
        Value::List(l) => has_rest(&l.items),
        Value::Vector(v) => has_rest(v),
        Value::MapLit(l) | Value::SetLit(l) => has_rest(&l.items),
        _ => false,
    })
}

fn rename_pct(f: &Value) -> Value {
    match f {
        Value::Symbol(s) if &*s.name == "%" => Value::Symbol(Symbol::at("%1", s.pos.clone())),
        Value::List(l) => {
            Value::List(Arc::new(List { items: l.items.iter().map(rename_pct).collect(), pos: l.pos.clone() }))
        }
        Value::Vector(v) => Value::vector(v.iter().map(rename_pct).collect()),
        Value::MapLit(l) => {
            Value::MapLit(Arc::new(Lit { items: l.items.iter().map(rename_pct).collect(), pos: l.pos.clone() }))
        }
        Value::SetLit(l) => {
            Value::SetLit(Arc::new(Lit { items: l.items.iter().map(rename_pct).collect(), pos: l.pos.clone() }))
        }
        _ => f.clone(),
    }
}
