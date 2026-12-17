//! Core builtins (port of `lisp/core.go`).

use std::borrow::Cow;
use std::sync::Arc;

use crate::error::{Error, LispError, Result};
use crate::eval::Interp;
use crate::gore;
use crate::print::{pr, str_val};
use crate::read::regex_err;
use crate::value::{
    compare, equal, seq_items, sort_items, to_float, truthy, type_name, Atom, Builtin, List, Map, Regex, Set, Value,
};

/// The most items a builtin will build into one collection.
pub const MAX_ITEMS: usize = 100_000;
/// The most bytes a builtin will build into one string.
pub const MAX_STRING: usize = 1 << 20;

pub(crate) fn check_size(n: usize) -> Result<()> {
    if n > MAX_ITEMS {
        return Err(Error::Other(format!("a collection grew past {MAX_ITEMS} items")));
    }
    Ok(())
}

fn check_string(s: String) -> Result<Value> {
    if s.len() > MAX_STRING {
        return Err(Error::Other(format!("a string grew past {MAX_STRING} bytes")));
    }
    Ok(Value::from(s))
}

/// Go's `get`: map lookup, vector/string index, set membership.
pub(crate) fn get(coll: &Value, key: &Value) -> Option<Value> {
    match coll {
        Value::Map(m) => m.get(key).cloned(),
        Value::Vector(v) => match key {
            Value::Int(i) if *i >= 0 && (*i as u64) < v.len() as u64 => Some(v[*i as usize].clone()),
            _ => None,
        },
        Value::Set(s) => s.has(key).then(|| key.clone()),
        Value::Str(s) => match key {
            // Go indexes bytes and turns the byte into a rune.
            Value::Int(i) if *i >= 0 && (*i as u64) < s.len() as u64 => {
                Some(Value::from(char::from(s.as_bytes()[*i as usize]).to_string()))
            }
            _ => None,
        },
        _ => None,
    }
}

fn nargs(name: &str, args: &[Value], min: usize, max: i64) -> Result<()> {
    let n = args.len();
    if n < min || (max >= 0 && n as i64 > max) {
        if min as i64 == max {
            return Err(Error::Other(format!("{name} takes {min} arguments, got {n}")));
        }
        if max < 0 {
            return Err(Error::Other(format!("{name} takes at least {min} arguments, got {n}")));
        }
        return Err(Error::Other(format!("{name} takes {min} to {max} arguments, got {n}")));
    }
    Ok(())
}

fn items<'a>(name: &str, v: &'a Value) -> Result<Cow<'a, [Value]>> {
    seq_items(v).ok_or_else(|| Error::Other(format!("{name} needs a collection, got a {}", type_name(v))))
}

fn number(name: &str, v: &Value) -> Result<Value> {
    match v {
        Value::Int(_) | Value::Float(_) => Ok(v.clone()),
        _ => Err(Error::Other(format!("{name} needs numbers, got a {}", type_name(v)))),
    }
}

fn to_int(name: &str, v: &Value) -> Result<i64> {
    match v {
        Value::Int(i) => return Ok(*i),
        Value::Float(f) if *f == f.trunc() => return Ok(*f as i64),
        _ => {}
    }
    Err(Error::Other(format!("{name} needs a whole number, got {}", pr(v))))
}

fn string<'a>(name: &str, v: &'a Value) -> Result<&'a str> {
    match v {
        Value::Str(s) => Ok(s),
        _ => Err(Error::Other(format!("{name} needs a string, got a {}", type_name(v)))),
    }
}

fn list_of(xs: Vec<Value>) -> Value {
    Value::List(Arc::new(List::new(xs)))
}

fn arith(
    name: &str,
    args: &[Value],
    unit: i64,
    iop: fn(i64, i64) -> i64,
    fop: fn(f64, f64) -> f64,
) -> Result<Value> {
    if args.is_empty() {
        return Ok(Value::Int(unit));
    }
    let mut acc = number(name, &args[0])?;
    let negated;
    let mut rest = &args[1..];
    if args.len() == 1 && name == "-" {
        negated = [acc];
        acc = Value::Int(unit);
        rest = &negated;
    }
    for a in rest {
        let b = number(name, a)?;
        acc = match (&acc, &b) {
            (Value::Int(x), Value::Int(y)) => Value::Int(iop(*x, *y)),
            _ => Value::Float(fop(to_float(&acc).unwrap_or(0.0), to_float(&b).unwrap_or(0.0))),
        };
    }
    Ok(acc)
}

fn compare_chain(name: &str, args: &[Value], ok: fn(i32) -> bool) -> Result<Value> {
    if args.is_empty() {
        return Err(Error::Other(format!("{name} needs at least one argument")));
    }
    for a in args {
        number(name, a)?;
    }
    for w in args.windows(2) {
        let c = compare(&w[0], &w[1]).map_err(Error::Other)?;
        if !ok(c) {
            return Ok(Value::Bool(false));
        }
    }
    Ok(Value::Bool(true))
}

fn conj(coll: &Value, xs: &[Value]) -> Result<Value> {
    match coll {
        Value::Nil => Ok(list_of(xs.iter().rev().cloned().collect())),
        Value::Vector(c) => {
            let mut out = Vec::with_capacity(c.len() + xs.len());
            out.extend(c.iter().cloned());
            out.extend(xs.iter().cloned());
            let n = out.len();
            check_size(n)?;
            Ok(Value::vector(out))
        }
        Value::List(c) => {
            let mut out: Vec<Value> = xs.iter().rev().cloned().collect();
            out.extend(c.items.iter().cloned());
            let n = out.len();
            check_size(n)?;
            Ok(list_of(out))
        }
        Value::Set(c) => Ok(Value::Set(Arc::new(c.conj(xs)))),
        Value::Map(c) => {
            let mut out = (**c).clone();
            for x in xs {
                match x {
                    Value::Vector(e) => {
                        if e.len() != 2 {
                            return Err(Error::msg("conj onto a map needs [key value] pairs"));
                        }
                        out.insert(e[0].clone(), e[1].clone());
                    }
                    Value::Map(e) => {
                        for (k, v) in e.iter() {
                            out.insert(k.clone(), v.clone());
                        }
                    }
                    Value::Nil => {}
                    _ => return Err(Error::msg("conj onto a map needs [key value] pairs")),
                }
            }
            check_size(out.len())?;
            Ok(Value::map(out))
        }
        _ => Err(Error::Other(format!("cannot conj onto a {}", type_name(coll)))),
    }
}

fn assoc_in(m: &Value, path: &[Value], v: Value) -> Result<Value> {
    if path.is_empty() {
        return Ok(v);
    }
    let cur = get(m, &path[0]).unwrap_or_default();
    let inner = assoc_in(&cur, &path[1..], v)?;
    assoc(m, &path[0], inner)
}

fn assoc(m: &Value, k: &Value, v: Value) -> Result<Value> {
    match m {
        Value::Nil => Ok(Value::map(Map::of([(k.clone(), v)]))),
        Value::Map(c) => {
            let out = c.assoc(k.clone(), v);
            check_size(out.len())?;
            Ok(Value::map(out))
        }
        Value::Vector(c) => {
            let i = match k {
                Value::Int(i) if *i >= 0 && (*i as u64) <= c.len() as u64 => *i as usize,
                _ => return Err(Error::Other(format!("assoc index {} is out of range", pr(k)))),
            };
            let mut out = (**c).clone();
            if i == c.len() {
                out.push(v);
            } else {
                out[i] = v;
            }
            Ok(Value::vector(out))
        }
        _ => Err(Error::Other(format!("cannot assoc onto a {}", type_name(m)))),
    }
}

fn sign(n: i64) -> i64 {
    if n < 0 {
        -1
    } else {
        1
    }
}

fn go_mod_i(x: i64, y: i64) -> i64 {
    let mut m = x.wrapping_rem(y);
    if m != 0 && (m < 0) != (y < 0) {
        m = m.wrapping_add(y);
    }
    m
}

fn go_mod_f(x: f64, y: f64) -> f64 {
    let mut m = x % y;
    if m != 0.0 && (m < 0.0) != (y < 0.0) {
        m += y;
    }
    m
}

pub(crate) fn install_core(i: &mut Interp) {
    i.def_fn("+", |_, a| arith("+", a, 0, i64::wrapping_add, |x, y| x + y));
    i.def_fn("*", |_, a| arith("*", a, 1, i64::wrapping_mul, |x, y| x * y));
    i.def_fn("-", |_, a| {
        if a.is_empty() {
            return Err(Error::msg("- needs at least one argument"));
        }
        arith("-", a, 0, i64::wrapping_sub, |x, y| x - y)
    });
    i.def_fn("/", |_, a| {
        if a.is_empty() {
            return Err(Error::msg("/ needs at least one argument"));
        }
        let one;
        let a: &[Value] = if a.len() == 1 {
            one = [Value::Int(1), a[0].clone()];
            &one
        } else {
            a
        };
        let mut acc = number("/", &a[0])?;
        for x in &a[1..] {
            let y = number("/", x)?;
            if to_float(&y) == Some(0.0) {
                return Err(Error::msg("divide by zero"));
            }
            if let (Value::Int(xi), Value::Int(yi)) = (&acc, &y) {
                if xi.wrapping_rem(*yi) == 0 {
                    acc = Value::Int(xi.wrapping_div(*yi));
                    continue;
                }
            }
            acc = Value::Float(to_float(&acc).unwrap_or(0.0) / to_float(&y).unwrap_or(0.0));
        }
        Ok(acc)
    });
    fn int_op(i: &mut Interp, name: &'static str, f: fn(i64, i64) -> i64, ff: fn(f64, f64) -> f64) {
        i.def_fn(name, move |_, a| {
            nargs(name, a, 2, 2)?;
            number(name, &a[0])?;
            number(name, &a[1])?;
            if to_float(&a[1]) == Some(0.0) {
                return Err(Error::msg("divide by zero"));
            }
            if let (Value::Int(x), Value::Int(y)) = (&a[0], &a[1]) {
                return Ok(Value::Int(f(*x, *y)));
            }
            Ok(Value::Float(ff(to_float(&a[0]).unwrap_or(0.0), to_float(&a[1]).unwrap_or(0.0))))
        });
    }
    int_op(i, "quot", i64::wrapping_div, |x, y| (x / y).trunc());
    int_op(i, "rem", i64::wrapping_rem, |x, y| x % y);
    int_op(i, "mod", go_mod_i, go_mod_f);
    i.def_fn("inc", |_, a| {
        nargs("inc", a, 1, 1)?;
        arith("inc", &[a[0].clone(), Value::Int(1)], 0, i64::wrapping_add, |x, y| x + y)
    });
    i.def_fn("dec", |_, a| {
        nargs("dec", a, 1, 1)?;
        arith("dec", &[a[0].clone(), Value::Int(1)], 0, i64::wrapping_sub, |x, y| x - y)
    });
    for (name, want) in [("max", 1), ("min", -1)] {
        i.def_fn(name, move |_, a| {
            nargs(name, a, 1, -1)?;
            let mut best = number(name, &a[0])?;
            for x in &a[1..] {
                number(name, x)?;
                if compare(x, &best).unwrap_or(0) == want {
                    best = x.clone();
                }
            }
            Ok(best)
        });
    }
    i.def_fn("abs", |_, a| {
        nargs("abs", a, 1, 1)?;
        match &a[0] {
            Value::Int(x) => Ok(Value::Int(if *x < 0 { x.wrapping_neg() } else { *x })),
            Value::Float(x) => Ok(Value::Float(x.abs())),
            _ => Err(Error::msg("abs needs a number")),
        }
    });
    i.def_fn("int", |_, a| {
        nargs("int", a, 1, 1)?;
        match &a[0] {
            Value::Int(x) => Ok(Value::Int(*x)),
            Value::Float(x) => Ok(Value::Int(*x as i64)),
            other => Err(Error::Other(format!("int needs a number, got a {}", type_name(other)))),
        }
    });
    i.def_fn("double", |_, a| {
        nargs("double", a, 1, 1)?;
        to_float(&a[0])
            .map(Value::Float)
            .ok_or_else(|| Error::Other(format!("double needs a number, got a {}", type_name(&a[0]))))
    });
    i.def_fn("round", |_, a| {
        nargs("round", a, 1, 1)?;
        let f = to_float(&a[0]).ok_or_else(|| Error::msg("round needs a number"))?;
        Ok(Value::Int(f.round() as i64))
    });
    i.def_fn("=", |_, a| Ok(Value::Bool(a.windows(2).all(|w| equal(&w[0], &w[1])))));
    i.def_fn("not=", |_, a| Ok(Value::Bool(!a.windows(2).all(|w| equal(&w[0], &w[1])))));
    i.def_fn("<", |_, a| compare_chain("<", a, |c| c < 0));
    i.def_fn(">", |_, a| compare_chain(">", a, |c| c > 0));
    i.def_fn("<=", |_, a| compare_chain("<=", a, |c| c <= 0));
    i.def_fn(">=", |_, a| compare_chain(">=", a, |c| c >= 0));
    i.def_fn("==", |_, a| compare_chain("==", a, |c| c == 0));
    i.def_fn("compare", |_, a| {
        nargs("compare", a, 2, 2)?;
        Ok(Value::Int(compare(&a[0], &a[1]).map_err(Error::Other)? as i64))
    });
    let num_preds: [(&'static str, fn(f64) -> bool); 5] = [
        ("zero?", |x| x == 0.0),
        ("pos?", |x| x > 0.0),
        ("neg?", |x| x < 0.0),
        ("even?", |x| x % 2.0 == 0.0),
        ("odd?", |x| (x % 2.0).abs() == 1.0),
    ];
    for (name, f) in num_preds {
        i.def_fn(name, move |_, a| {
            nargs(name, a, 1, 1)?;
            let x = to_float(&a[0])
                .ok_or_else(|| Error::Other(format!("{name} needs a number, got a {}", type_name(&a[0]))))?;
            Ok(Value::Bool(f(x)))
        });
    }
    let type_preds: [(&'static str, fn(&Value) -> bool); 18] = [
        ("not", |x| !truthy(x)),
        ("nil?", |x| x.is_nil()),
        ("some?", |x| !x.is_nil()),
        ("true?", |x| matches!(x, Value::Bool(true))),
        ("false?", |x| matches!(x, Value::Bool(false))),
        ("number?", |x| to_float(x).is_some()),
        ("integer?", |x| matches!(x, Value::Int(_))),
        ("float?", |x| matches!(x, Value::Float(_))),
        ("string?", |x| matches!(x, Value::Str(_))),
        ("keyword?", |x| matches!(x, Value::Keyword(_))),
        ("boolean?", |x| matches!(x, Value::Bool(_))),
        ("map?", |x| matches!(x, Value::Map(_))),
        ("vector?", |x| matches!(x, Value::Vector(_))),
        ("list?", |x| matches!(x, Value::List(_))),
        ("set?", |x| matches!(x, Value::Set(_))),
        ("fn?", |x| matches!(x, Value::Fn(_) | Value::Builtin(_))),
        ("coll?", |x| matches!(x, Value::List(_) | Value::Vector(_) | Value::Map(_) | Value::Set(_))),
        ("sequential?", |x| matches!(x, Value::List(_) | Value::Vector(_))),
    ];
    for (name, f) in type_preds {
        i.def_fn(name, move |_, a| {
            nargs(name, a, 1, 1)?;
            Ok(Value::Bool(f(&a[0])))
        });
    }
    i.def_fn("empty?", |_, a| {
        nargs("empty?", a, 1, 1)?;
        let xs = items("empty?", &a[0])?;
        Ok(Value::Bool(xs.is_empty()))
    });
    i.def_fn("count", |_, a| {
        nargs("count", a, 1, 1)?;
        if let Value::Str(s) = &a[0] {
            return Ok(Value::Int(s.chars().count() as i64));
        }
        Ok(Value::Int(items("count", &a[0])?.len() as i64))
    });
    i.def_fn("str", |i, a| {
        let mut b = String::new();
        for x in a {
            b.push_str(&str_val(x));
            if b.len() > MAX_STRING {
                break;
            }
        }
        i.charge((b.len() / 64) as i64)?;
        check_string(b)
    });
    i.def_fn("pr-str", |_, a| check_string(a.iter().map(pr).collect::<Vec<_>>().join(" ")));
    i.def_fn("keyword", |_, a| {
        nargs("keyword", a, 1, 1)?;
        match &a[0] {
            Value::Keyword(k) => Ok(Value::Keyword(k.clone())),
            Value::Str(s) => Ok(Value::kw(s.clone())),
            _ => Err(Error::msg("keyword needs a string")),
        }
    });
    i.def_fn("name", |_, a| {
        nargs("name", a, 1, 1)?;
        match &a[0] {
            Value::Keyword(k) => {
                let s: &str = &k.0;
                Ok(Value::from(s.rsplit_once('/').map_or(s, |(_, n)| n)))
            }
            Value::Str(s) => Ok(Value::Str(s.clone())),
            Value::Symbol(s) => Ok(Value::Str(s.name.clone())),
            _ => Err(Error::msg("name needs a keyword or string")),
        }
    });
    i.def_fn("subs", |_, a| {
        nargs("subs", a, 2, 3)?;
        let s = string("subs", &a[0])?;
        let r: Vec<char> = s.chars().collect();
        let start = to_int("subs", &a[1])?;
        let end = if a.len() == 3 { to_int("subs", &a[2])? } else { r.len() as i64 };
        if start < 0 || end > r.len() as i64 || start > end {
            return Err(Error::Other(format!("subs range {start} to {end} is outside a string of {}", r.len())));
        }
        Ok(Value::from(r[start as usize..end as usize].iter().collect::<String>()))
    });
    i.def_fn("list", |_, a| Ok(list_of(a.to_vec())));
    i.def_fn("vector", |_, a| Ok(Value::vector(a.to_vec())));
    i.def_fn("vec", |_, a| {
        nargs("vec", a, 1, 1)?;
        Ok(Value::vector(items("vec", &a[0])?.into_owned()))
    });
    i.def_fn("hash-map", |_, a| {
        if a.len() % 2 != 0 {
            return Err(Error::msg("hash-map needs key and value pairs"));
        }
        Ok(Value::map(Map::from_flat(a)))
    });
    i.def_fn("hash-set", |_, a| Ok(Value::set(a.iter().cloned())));
    i.def_fn("set", |_, a| {
        nargs("set", a, 1, 1)?;
        Ok(Value::set(items("set", &a[0])?.iter().cloned()))
    });
    i.def_fn("seq", |_, a| {
        nargs("seq", a, 1, 1)?;
        let xs = items("seq", &a[0])?;
        if xs.is_empty() {
            return Ok(Value::Nil);
        }
        Ok(list_of(xs.into_owned()))
    });
    i.def_fn("first", |_, a| {
        nargs("first", a, 1, 1)?;
        Ok(items("first", &a[0])?.first().cloned().unwrap_or_default())
    });
    i.def_fn("second", |_, a| {
        nargs("second", a, 1, 1)?;
        Ok(items("second", &a[0])?.get(1).cloned().unwrap_or_default())
    });
    i.def_fn("last", |_, a| {
        nargs("last", a, 1, 1)?;
        Ok(items("last", &a[0])?.last().cloned().unwrap_or_default())
    });
    i.def_fn("rest", |_, a| {
        nargs("rest", a, 1, 1)?;
        let xs = items("rest", &a[0])?;
        if xs.is_empty() {
            return Ok(list_of(Vec::new()));
        }
        Ok(list_of(xs[1..].to_vec()))
    });
    i.def_fn("next", |_, a| {
        nargs("next", a, 1, 1)?;
        let xs = items("next", &a[0])?;
        if xs.len() < 2 {
            return Ok(Value::Nil);
        }
        Ok(list_of(xs[1..].to_vec()))
    });
    i.def_fn("butlast", |_, a| {
        nargs("butlast", a, 1, 1)?;
        let xs = items("butlast", &a[0])?;
        if xs.len() < 2 {
            return Ok(Value::Nil);
        }
        Ok(list_of(xs[..xs.len() - 1].to_vec()))
    });
    i.def_fn("nth", |_, a| {
        nargs("nth", a, 2, 3)?;
        let xs = items("nth", &a[0])?;
        let idx = to_int("nth", &a[1])?;
        if idx < 0 || idx as u64 >= xs.len() as u64 {
            if a.len() == 3 {
                return Ok(a[2].clone());
            }
            return Err(Error::Other(format!("nth index {idx} is out of range for {} items", xs.len())));
        }
        Ok(xs[idx as usize].clone())
    });
    i.def_fn("cons", |_, a| {
        nargs("cons", a, 2, 2)?;
        let xs = items("cons", &a[1])?;
        let mut out = Vec::with_capacity(xs.len() + 1);
        out.push(a[0].clone());
        out.extend(xs.iter().cloned());
        let n = out.len();
        check_size(n)?;
        Ok(list_of(out))
    });
    i.def_fn("conj", |_, a| {
        nargs("conj", a, 1, -1)?;
        conj(&a[0], &a[1..])
    });
    i.def_fn("disj", |_, a| {
        nargs("disj", a, 1, -1)?;
        let s = match &a[0] {
            Value::Nil => return Ok(Value::Nil),
            Value::Set(s) => s,
            other => return Err(Error::Other(format!("disj needs a set, got a {}", type_name(other)))),
        };
        Ok(Value::set(s.items().iter().filter(|x| !a[1..].iter().any(|y| equal(x, y))).cloned()))
    });
    i.def_fn("concat", |_, a| {
        let mut out = Vec::new();
        for x in a {
            out.extend(items("concat", x)?.iter().cloned());
            check_size(out.len())?;
        }
        Ok(list_of(out))
    });
    i.def_fn("into", |_, a| {
        nargs("into", a, 2, 2)?;
        let xs = items("into", &a[1])?;
        conj(&a[0], &xs)
    });
    i.def_fn("empty", |_, a| {
        nargs("empty", a, 1, 1)?;
        Ok(match &a[0] {
            Value::Vector(_) => Value::vector(Vec::new()),
            Value::Map(_) => Value::map(Map::new()),
            Value::Set(_) => Value::Set(Arc::new(Set::default())),
            Value::List(_) => list_of(Vec::new()),
            _ => Value::Nil,
        })
    });
    i.def_fn("get", |_, a| {
        nargs("get", a, 2, 3)?;
        match get(&a[0], &a[1]) {
            Some(v) => Ok(v),
            None if a.len() == 3 => Ok(a[2].clone()),
            None => Ok(Value::Nil),
        }
    });
    i.def_fn("get-in", |_, a| {
        nargs("get-in", a, 2, 3)?;
        let path = items("get-in", &a[1])?;
        let mut cur = a[0].clone();
        for k in path.iter() {
            match get(&cur, k) {
                Some(v) => cur = v,
                None => return Ok(if a.len() == 3 { a[2].clone() } else { Value::Nil }),
            }
        }
        Ok(cur)
    });
    i.def_fn("contains?", |_, a| {
        nargs("contains?", a, 2, 2)?;
        Ok(Value::Bool(get(&a[0], &a[1]).is_some()))
    });
    i.def_fn("assoc", |_, a| {
        if a.len() < 3 || a.len() % 2 != 1 {
            return Err(Error::msg("assoc needs a map and key value pairs"));
        }
        let mut m = a[0].clone();
        for kv in a[1..].chunks(2) {
            m = assoc(&m, &kv[0], kv[1].clone())?;
        }
        Ok(m)
    });
    i.def_fn("assoc-in", |_, a| {
        nargs("assoc-in", a, 3, 3)?;
        let path = items("assoc-in", &a[1])?;
        assoc_in(&a[0], &path, a[2].clone())
    });
    i.def_fn("dissoc", |_, a| {
        nargs("dissoc", a, 1, -1)?;
        let mut m = match &a[0] {
            Value::Nil => return Ok(Value::Nil),
            Value::Map(m) => (**m).clone(),
            _ => return Err(Error::msg("dissoc needs a map")),
        };
        for k in &a[1..] {
            m = m.dissoc(k);
        }
        Ok(Value::map(m))
    });
    i.def_fn("update", |i, a| {
        nargs("update", a, 3, -1)?;
        let cur = get(&a[0], &a[1]).unwrap_or_default();
        let mut args = vec![cur];
        args.extend(a[3..].iter().cloned());
        let v = i.call(&a[2], args)?;
        assoc(&a[0], &a[1], v)
    });
    i.def_fn("update-in", |i, a| {
        nargs("update-in", a, 3, -1)?;
        let path = items("update-in", &a[1])?.into_owned();
        let mut cur = a[0].clone();
        for k in &path {
            cur = get(&cur, k).unwrap_or_default();
        }
        let mut args = vec![cur];
        args.extend(a[3..].iter().cloned());
        let v = i.call(&a[2], args)?;
        assoc_in(&a[0], &path, v)
    });
    i.def_fn("merge", |_, a| {
        let mut out: Option<Map> = None;
        for x in a {
            let m = match x {
                Value::Nil => continue,
                Value::Map(m) => m,
                other => return Err(Error::Other(format!("merge needs maps, got a {}", type_name(other)))),
            };
            match &mut out {
                None => out = Some((**m).clone()),
                Some(o) => {
                    for (k, v) in m.iter() {
                        o.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        match out {
            None => Ok(Value::Nil),
            Some(o) => {
                check_size(o.len())?;
                Ok(Value::map(o))
            }
        }
    });
    i.def_fn("keys", |_, a| {
        nargs("keys", a, 1, 1)?;
        match &a[0] {
            Value::Map(m) if m.is_empty() => Ok(Value::Nil),
            Value::Map(m) => Ok(list_of(m.keys().to_vec())),
            Value::Nil => Ok(Value::Nil),
            _ => Err(Error::msg("keys needs a map")),
        }
    });
    i.def_fn("vals", |_, a| {
        nargs("vals", a, 1, 1)?;
        match &a[0] {
            Value::Map(m) if m.is_empty() => Ok(Value::Nil),
            Value::Map(m) => Ok(list_of(m.vals().cloned().collect())),
            Value::Nil => Ok(Value::Nil),
            _ => Err(Error::msg("vals needs a map")),
        }
    });
    i.def_fn("select-keys", |_, a| {
        nargs("select-keys", a, 2, 2)?;
        let ks = items("select-keys", &a[1])?;
        let mut out = Map::new();
        for k in ks.iter() {
            if let Some(v) = get(&a[0], k) {
                out.insert(k.clone(), v);
            }
        }
        Ok(Value::map(out))
    });
    i.def_fn("zipmap", |_, a| {
        nargs("zipmap", a, 2, 2)?;
        let ks = items("zipmap", &a[0])?;
        let vs = items("zipmap", &a[1])?;
        let mut out = Map::new();
        for (k, v) in ks.iter().zip(vs.iter()) {
            out.insert(k.clone(), v.clone());
        }
        Ok(Value::map(out))
    });
    install_seq(i);
    install_fns(i);
    install_strings(i);
}

type SeqFn = fn(&mut Interp, &Value, Vec<Value>) -> Result<Value>;

fn seq_fn(i: &mut Interp, name: &'static str, f: SeqFn) {
    i.def_fn(name, move |i, a| {
        nargs(name, a, 2, 2)?;
        let xs = items(name, &a[1])?.into_owned();
        f(i, &a[0], xs)
    });
}

fn map_items(i: &mut Interp, f: &Value, xs: Vec<Value>) -> Result<Vec<Value>> {
    let mut out = Vec::with_capacity(xs.len());
    for x in xs {
        out.push(i.call(f, vec![x])?);
    }
    Ok(out)
}

fn keep_items(i: &mut Interp, f: &Value, xs: Vec<Value>, want: bool) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for x in xs {
        if i.pred(f, x.clone())? == want {
            out.push(x);
        }
    }
    Ok(out)
}

fn install_seq(i: &mut Interp) {
    i.def_fn("map", |i, a| {
        nargs("map", a, 2, -1)?;
        if a.len() == 2 {
            let xs = items("map", &a[1])?.into_owned();
            return Ok(list_of(map_items(i, &a[0], xs)?));
        }
        let mut colls = Vec::new();
        let mut n = usize::MAX;
        for c in &a[1..] {
            let xs = items("map", c)?.into_owned();
            n = n.min(xs.len());
            colls.push(xs);
        }
        let mut out = Vec::with_capacity(n);
        for k in 0..n {
            let args = colls.iter().map(|c| c[k].clone()).collect();
            out.push(i.call(&a[0], args)?);
        }
        Ok(list_of(out))
    });
    seq_fn(i, "mapv", |i, f, xs| Ok(Value::vector(map_items(i, f, xs)?)));
    seq_fn(i, "map-indexed", |i, f, xs| {
        let mut out = Vec::with_capacity(xs.len());
        for (k, x) in xs.into_iter().enumerate() {
            out.push(i.call(f, vec![Value::Int(k as i64), x])?);
        }
        Ok(list_of(out))
    });
    seq_fn(i, "mapcat", |i, f, xs| {
        let mut out = Vec::new();
        for x in xs {
            let v = i.call(f, vec![x])?;
            out.extend(items("mapcat", &v)?.iter().cloned());
            check_size(out.len())?;
        }
        Ok(list_of(out))
    });
    seq_fn(i, "filter", |i, f, xs| Ok(list_of(keep_items(i, f, xs, true)?)));
    seq_fn(i, "filterv", |i, f, xs| Ok(Value::vector(keep_items(i, f, xs, true)?)));
    seq_fn(i, "remove", |i, f, xs| Ok(list_of(keep_items(i, f, xs, false)?)));
    seq_fn(i, "keep", |i, f, xs| {
        let mut out = Vec::new();
        for x in xs {
            let v = i.call(f, vec![x])?;
            if !v.is_nil() {
                out.push(v);
            }
        }
        Ok(list_of(out))
    });
    seq_fn(i, "some", |i, f, xs| {
        for x in xs {
            let v = i.call(f, vec![x])?;
            if truthy(&v) {
                return Ok(v);
            }
        }
        Ok(Value::Nil)
    });
    seq_fn(i, "every?", |i, f, xs| {
        for x in xs {
            if !i.pred(f, x)? {
                return Ok(Value::Bool(false));
            }
        }
        Ok(Value::Bool(true))
    });
    seq_fn(i, "not-any?", |i, f, xs| {
        for x in xs {
            if i.pred(f, x)? {
                return Ok(Value::Bool(false));
            }
        }
        Ok(Value::Bool(true))
    });
    seq_fn(i, "take-while", |i, f, xs| {
        for (k, x) in xs.iter().enumerate() {
            if !i.pred(f, x.clone())? {
                return Ok(list_of(xs[..k].to_vec()));
            }
        }
        Ok(list_of(xs))
    });
    seq_fn(i, "drop-while", |i, f, xs| {
        for (k, x) in xs.iter().enumerate() {
            if !i.pred(f, x.clone())? {
                return Ok(list_of(xs[k..].to_vec()));
            }
        }
        Ok(list_of(Vec::new()))
    });
    seq_fn(i, "group-by", |i, f, xs| {
        let mut out = Map::new();
        for x in xs {
            let k = i.call(f, vec![x.clone()])?;
            let mut v = match out.get(&k) {
                Some(Value::Vector(v)) => (**v).clone(),
                _ => Vec::new(),
            };
            v.push(x);
            out.insert(k, Value::vector(v));
        }
        Ok(Value::map(out))
    });
    seq_fn(i, "sort-by", |i, f, xs| {
        let mut out = xs;
        let mut key = |x: &Value| i.call(f, vec![x.clone()]);
        sort_items(&mut out, Some(&mut key), None, Error::Other)?;
        Ok(list_of(out))
    });
    i.def_fn("sort", |i, a| {
        nargs("sort", a, 1, 2)?;
        let mut out = items("sort", &a[a.len() - 1])?.into_owned();
        if a.len() == 2 {
            let cmp_fn = a[0].clone();
            let mut less = |x: &Value, y: &Value| -> Result<bool> {
                let v = i.call(&cmp_fn, vec![x.clone(), y.clone()])?;
                if let Value::Int(n) = v {
                    return Ok(n < 0);
                }
                Ok(truthy(&v))
            };
            sort_items(&mut out, None, Some(&mut less), Error::Other)?;
        } else {
            sort_items::<Error>(&mut out, None, None, Error::Other)?;
        }
        Ok(list_of(out))
    });
    i.def_fn("reduce", |i, a| {
        nargs("reduce", a, 2, 3)?;
        let mut xs = items("reduce", &a[a.len() - 1])?.into_owned();
        let mut acc;
        if a.len() == 3 {
            acc = a[1].clone();
        } else {
            if xs.is_empty() {
                return i.call(&a[0], Vec::new());
            }
            acc = xs.remove(0);
        }
        for x in xs {
            acc = i.call(&a[0], vec![acc, x])?;
        }
        Ok(acc)
    });
    i.def_fn("apply", |i, a| {
        nargs("apply", a, 2, -1)?;
        let last = items("apply", &a[a.len() - 1])?;
        let mut args: Vec<Value> = a[1..a.len() - 1].to_vec();
        args.extend(last.iter().cloned());
        i.call(&a[0], args)
    });
    i.def_fn("range", |i, a| {
        nargs("range", a, 1, 3)?;
        let (mut start, mut step) = (0i64, 1i64);
        let end;
        if a.len() == 1 {
            end = to_int("range", &a[0])?;
        } else {
            start = to_int("range", &a[0])?;
            end = to_int("range", &a[1])?;
            if a.len() == 3 {
                step = to_int("range", &a[2])?;
            }
        }
        if step == 0 {
            return Err(Error::msg("range step cannot be 0"));
        }
        let n = end.wrapping_sub(start).wrapping_add(step).wrapping_sub(sign(step)).wrapping_div(step).max(0);
        check_size(n.min(MAX_ITEMS as i64 + 1) as usize)?;
        i.charge(n)?;
        let mut out = Vec::with_capacity(n as usize);
        let mut k = start;
        while (step > 0 && k < end) || (step < 0 && k > end) {
            out.push(Value::Int(k));
            k = match k.checked_add(step) {
                Some(k) => k,
                None => break,
            };
        }
        Ok(list_of(out))
    });
    i.def_fn("take", |_, a| {
        nargs("take", a, 2, 2)?;
        let n = to_int("take", &a[0])?;
        let xs = items("take", &a[1])?;
        let n = n.clamp(0, xs.len() as i64) as usize;
        Ok(list_of(xs[..n].to_vec()))
    });
    i.def_fn("drop", |_, a| {
        nargs("drop", a, 2, 2)?;
        let n = to_int("drop", &a[0])?;
        let xs = items("drop", &a[1])?;
        let n = n.clamp(0, xs.len() as i64) as usize;
        Ok(list_of(xs[n..].to_vec()))
    });
    i.def_fn("reverse", |_, a| {
        nargs("reverse", a, 1, 1)?;
        Ok(list_of(items("reverse", &a[0])?.iter().rev().cloned().collect()))
    });
    i.def_fn("distinct", |_, a| {
        nargs("distinct", a, 1, 1)?;
        let xs = items("distinct", &a[0])?;
        Ok(list_of(Set::new(xs.iter().cloned()).items().to_vec()))
    });
    i.def_fn("frequencies", |_, a| {
        nargs("frequencies", a, 1, 1)?;
        let xs = items("frequencies", &a[0])?;
        let mut out = Map::new();
        for x in xs.iter() {
            let c = out.get(x).and_then(Value::as_int).unwrap_or(0);
            out.insert(x.clone(), Value::Int(c + 1));
        }
        Ok(Value::map(out))
    });
    i.def_fn("interpose", |_, a| {
        nargs("interpose", a, 2, 2)?;
        let xs = items("interpose", &a[1])?;
        let mut out = Vec::with_capacity(xs.len() * 2);
        for (k, x) in xs.iter().enumerate() {
            if k > 0 {
                out.push(a[0].clone());
            }
            out.push(x.clone());
        }
        Ok(list_of(out))
    });
    i.def_fn("partition", |_, a| {
        nargs("partition", a, 2, 2)?;
        let n = match to_int("partition", &a[0]) {
            Ok(n) if n > 0 => n as usize,
            _ => return Err(Error::msg("partition needs a positive size")),
        };
        let xs = items("partition", &a[1])?;
        Ok(list_of(xs.chunks_exact(n).map(|c| list_of(c.to_vec())).collect()))
    });
}

fn install_fns(i: &mut Interp) {
    i.def_fn("identity", |_, a| {
        nargs("identity", a, 1, 1)?;
        Ok(a[0].clone())
    });
    i.def_fn("constantly", |_, a| {
        nargs("constantly", a, 1, 1)?;
        let v = a[0].clone();
        Ok(Value::Builtin(Arc::new(Builtin::new("constantly", move |_, _| Ok(v.clone())))))
    });
    i.def_fn("partial", |_, a| {
        nargs("partial", a, 1, -1)?;
        let f = a[0].clone();
        let pre = a[1..].to_vec();
        Ok(Value::Builtin(Arc::new(Builtin::new("partial", move |i, rest| {
            let mut args = pre.clone();
            args.extend(rest.iter().cloned());
            i.call(&f, args)
        }))))
    });
    i.def_fn("comp", |_, a| {
        let fs = a.to_vec();
        Ok(Value::Builtin(Arc::new(Builtin::new("comp", move |i, args| {
            let Some(last) = fs.last() else {
                if args.len() == 1 {
                    return Ok(args[0].clone());
                }
                return Err(Error::msg("comp of nothing takes one argument"));
            };
            let mut v = i.call(last, args.to_vec())?;
            for f in fs[..fs.len() - 1].iter().rev() {
                v = i.call(f, vec![v])?;
            }
            Ok(v)
        }))))
    });
    i.def_fn("juxt", |_, a| {
        let fs = a.to_vec();
        Ok(Value::Builtin(Arc::new(Builtin::new("juxt", move |i, args| {
            let mut out = Vec::with_capacity(fs.len());
            for f in &fs {
                out.push(i.call(f, args.to_vec())?);
            }
            Ok(Value::vector(out))
        }))))
    });
    i.def_fn("atom", |_, a| {
        nargs("atom", a, 1, 1)?;
        Ok(Value::Atom(Arc::new(Atom::new(a[0].clone()))))
    });
    i.def_fn("deref", |_, a| {
        nargs("deref", a, 1, 1)?;
        match &a[0] {
            Value::Atom(at) => Ok(at.get()),
            _ => Err(Error::msg("deref needs an atom")),
        }
    });
    i.def_fn("reset!", |_, a| {
        nargs("reset!", a, 2, 2)?;
        match &a[0] {
            Value::Atom(at) => {
                at.set(a[1].clone());
                Ok(a[1].clone())
            }
            _ => Err(Error::msg("reset! needs an atom")),
        }
    });
    i.def_fn("swap!", |i, a| {
        nargs("swap!", a, 2, -1)?;
        let at = match &a[0] {
            Value::Atom(at) => at.clone(),
            _ => return Err(Error::msg("swap! needs an atom")),
        };
        let mut args = vec![at.get()];
        args.extend(a[2..].iter().cloned());
        let v = i.call(&a[1], args)?;
        at.set(v.clone());
        Ok(v)
    });
    i.def_fn("ex-info", |_, a| {
        nargs("ex-info", a, 1, 2)?;
        let data = a.get(1).cloned().unwrap_or_default();
        Ok(Value::map(Map::of([(Value::kw("message"), Value::from(str_val(&a[0]))), (Value::kw("data"), data)])))
    });
    i.def_fn("throw", |_, a| {
        nargs("throw", a, 1, 1)?;
        if let Value::Map(m) = &a[0] {
            let msg = m.get_kw("message").cloned().unwrap_or_default();
            let data = m.get_kw("data").cloned().unwrap_or_default();
            return Err(Error::Lisp(LispError { msg: str_val(&msg), data, ..Default::default() }));
        }
        Err(Error::Lisp(LispError::new(str_val(&a[0]))))
    });
}

/// Go's `strings.ToLower`/`ToUpper` use simple (one rune to one rune) case mapping.
fn go_case(s: &str, upper: bool) -> String {
    s.chars()
        .map(|c| {
            let mut it: Box<dyn Iterator<Item = char>> =
                if upper { Box::new(c.to_uppercase()) } else { Box::new(c.to_lowercase()) };
            let first = it.next().unwrap_or(c);
            if it.next().is_none() {
                first
            } else if !upper && c == '\u{130}' {
                'i'
            } else {
                c
            }
        })
        .collect()
}

fn install_strings(i: &mut Interp) {
    let s1: [(&'static str, fn(&str) -> Value); 5] = [
        ("str/lower-case", |s| Value::from(go_case(s, false))),
        ("str/upper-case", |s| Value::from(go_case(s, true))),
        ("str/trim", |s| Value::from(s.trim())),
        ("str/blank?", |s| Value::Bool(s.trim().is_empty())),
        ("str/split-lines", |s| {
            Value::vector(s.split('\n').map(|l| Value::from(l.strip_suffix('\r').unwrap_or(l))).collect())
        }),
    ];
    for (name, f) in s1 {
        i.def_fn(name, move |_, a| {
            nargs(name, a, 1, 1)?;
            Ok(f(string(name, &a[0])?))
        });
    }
    let s2: [(&'static str, fn(&str, &str) -> Value); 4] = [
        ("str/includes?", |a, b| Value::Bool(a.contains(b))),
        ("str/starts-with?", |a, b| Value::Bool(a.starts_with(b))),
        ("str/ends-with?", |a, b| Value::Bool(a.ends_with(b))),
        ("str/index-of", |a, b| match a.find(b) {
            Some(k) => Value::Int(a[..k].chars().count() as i64),
            None => Value::Nil,
        }),
    ];
    for (name, f) in s2 {
        i.def_fn(name, move |_, a| {
            nargs(name, a, 2, 2)?;
            let x = string(name, &a[0])?;
            let y = string(name, &a[1])?;
            Ok(f(x, y))
        });
    }
    i.def_fn("str/join", |_, a| {
        nargs("str/join", a, 1, 2)?;
        let sep = if a.len() == 2 { str_val(&a[0]) } else { String::new() };
        let xs = items("str/join", &a[a.len() - 1])?;
        check_string(xs.iter().map(str_val).collect::<Vec<_>>().join(&sep))
    });
    i.def_fn("str/split", |_, a| {
        nargs("str/split", a, 2, 2)?;
        let s = string("str/split", &a[0])?;
        let parts: Vec<String> = match &a[1] {
            Value::Str(sep) if sep.is_empty() => s.chars().map(String::from).collect(),
            Value::Str(sep) => s.split(&**sep).map(String::from).collect(),
            Value::Regex(re) => gore::split(&re.re, s),
            _ => return Err(Error::msg("str/split needs a string or regex separator")),
        };
        Ok(Value::vector(parts.into_iter().map(Value::from).collect()))
    });
    i.def_fn("str/replace", |_, a| {
        nargs("str/replace", a, 3, 3)?;
        let s = string("str/replace", &a[0])?;
        let to = string("str/replace", &a[2])?;
        match &a[1] {
            Value::Str(from) => check_string(s.replace(&**from, to)),
            Value::Regex(re) => check_string(gore::replace_all(&re.re, s, to)),
            _ => Err(Error::msg("str/replace needs a string or regex to match")),
        }
    });
    i.def_fn("re-pattern", |_, a| {
        nargs("re-pattern", a, 1, 1)?;
        let s = string("re-pattern", &a[0])?;
        match Regex::new(s) {
            Ok(re) => Ok(Value::Regex(Arc::new(re))),
            Err(e) => Err(Error::Other(format!("bad regex: {}", regex_err(&e, s)))),
        }
    });
    fn matched(m: Vec<String>) -> Value {
        if m.len() == 1 {
            return Value::from(m.into_iter().next().unwrap_or_default());
        }
        Value::vector(m.into_iter().map(Value::from).collect())
    }
    fn re_args<'a>(name: &str, a: &'a [Value]) -> Result<(&'a Arc<Regex>, &'a str)> {
        nargs(name, a, 2, 2)?;
        let re = match &a[0] {
            Value::Regex(re) => re,
            _ => return Err(Error::Other(format!("{name} needs a regex first"))),
        };
        if a[1].is_nil() {
            return Ok((re, ""));
        }
        Ok((re, string(name, &a[1])?))
    }
    i.def_fn("re-find", |_, a| {
        let (re, s) = re_args("re-find", a)?;
        Ok(re.re.captures(s).map_or(Value::Nil, |c| matched(gore::groups(&c))))
    });
    i.def_fn("re-matches", |_, a| {
        let (re, s) = re_args("re-matches", a)?;
        match re.re.captures(s) {
            Some(c) => {
                let m = c.get(0).expect("group 0 always matches");
                if m.start() != 0 || m.end() != s.len() {
                    return Ok(Value::Nil);
                }
                Ok(matched(gore::groups(&c)))
            }
            None => Ok(Value::Nil),
        }
    });
    i.def_fn("re-seq", |_, a| {
        let (re, s) = re_args("re-seq", a)?;
        let out = gore::find_all(&re.re, s, MAX_ITEMS as i64).iter().map(|c| matched(gore::groups(c))).collect();
        Ok(list_of(out))
    });
}
