//! The evaluator (port of `lisp/eval.go`).

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::core::{check_size, get, install_core};
use crate::error::{err_at, Error, LispError, Result};
use crate::print::pr;
use crate::read::read;
use crate::value::{equal, seq_items, truthy, type_name, Arity, Builtin, Fn, List, Map, Pos, Set, Symbol, Value};

const MAX_DEPTH: i64 = 800;

/// One lexical scope. Scopes are shared and mutable, exactly like Go's `*env`:
/// a closure made while a `let` is still binding sees the later bindings too.
pub(crate) struct Frame {
    vars: Mutex<HashMap<Arc<str>, Value>>,
    parent: Env,
}

pub(crate) type Env = Option<Arc<Frame>>;

fn lookup(e: &Env, name: &str) -> Option<Value> {
    let mut cur = e.as_ref();
    while let Some(f) = cur {
        if let Some(v) = f.vars.lock().get(name) {
            return Some(v.clone());
        }
        cur = f.parent.as_ref();
    }
    None
}

fn new_env(parent: &Env) -> Arc<Frame> {
    Arc::new(Frame { vars: Mutex::new(HashMap::new()), parent: parent.clone() })
}

fn set(e: &Arc<Frame>, name: Arc<str>, v: Value) {
    e.vars.lock().insert(name, v);
}

/// The result of evaluating a form: a value, or a `recur` heading for the
/// nearest `loop` or `fn` (Go's `*recurSig`).
pub(crate) enum Ev {
    V(Value),
    Recur(Vec<Value>),
}

/// An interpreter: globals, budgets and the current call position.
///
/// `Interp` is `Send + Sync`; it is not internally locked, so share it behind a mutex.
pub struct Interp {
    globals: HashMap<Arc<str>, Value>,
    builtins: HashSet<Arc<str>>,
    /// Steps allowed per top-level call (`0` = unlimited).
    pub max_steps: i64,
    /// Wall time allowed per top-level call (`Duration::ZERO` = unlimited).
    pub max_time: Duration,
    steps: i64,
    deadline: Option<Instant>,
    depth: i64,
    running: bool,
    call_pos: Pos,
    /// Free slot for the embedding host (Go's `Host any`).
    pub host: Option<Arc<dyn Any + Send + Sync>>,
}

impl Default for Interp {
    fn default() -> Self {
        Interp::new()
    }
}

/// A saved budget/call state, for parking an interpreter while a host call
/// waits (Go's `State`).
#[derive(Clone, Debug)]
pub struct State {
    max_steps: i64,
    max_time: Duration,
    steps: i64,
    deadline: Option<Instant>,
    depth: i64,
    running: bool,
    call_pos: Pos,
    at: Instant,
}

impl Interp {
    /// A fresh interpreter with every core builtin installed.
    pub fn new() -> Interp {
        let mut i = Interp {
            globals: HashMap::new(),
            builtins: HashSet::new(),
            max_steps: 0,
            max_time: Duration::ZERO,
            steps: 0,
            deadline: None,
            depth: 0,
            running: false,
            call_pos: Pos::default(),
            host: None,
        };
        install_core(&mut i);
        i
    }

    /// Defines a protected global (scripts cannot redefine it).
    pub fn def(&mut self, name: &str, v: Value) {
        let name: Arc<str> = Arc::from(name);
        self.globals.insert(name.clone(), v);
        self.builtins.insert(name);
    }

    /// Defines a host function.
    pub fn def_fn(
        &mut self,
        name: &str,
        f: impl std::ops::Fn(&mut Interp, &[Value]) -> Result<Value> + Send + Sync + 'static,
    ) {
        self.def(name, Value::Builtin(Arc::new(Builtin::new(name, f))));
    }

    pub fn global(&self, name: &str) -> Option<Value> {
        self.globals.get(name).cloned()
    }

    /// Where the builtin that is running now was called from.
    pub fn call_pos(&self) -> Pos {
        self.call_pos.clone()
    }

    /// Steps used so far by the current top-level call.
    pub fn steps(&self) -> i64 {
        self.steps
    }

    /// Whether a top-level call is in progress.
    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Sets both budgets at once.
    pub fn set_budget(&mut self, max_steps: i64, max_time: Duration) {
        self.max_steps = max_steps;
        self.max_time = max_time;
    }

    fn enter(&mut self) -> bool {
        if self.running {
            return false;
        }
        self.running = true;
        self.steps = 0;
        self.depth = 0;
        self.deadline = None;
        if self.max_time > Duration::ZERO {
            self.deadline = Some(Instant::now() + self.max_time);
        }
        true
    }

    fn leave(&mut self, entered: bool) {
        if entered {
            self.running = false;
        }
    }

    /// Reads and evaluates every form in `src`.
    pub fn load(&mut self, file: &str, src: &str) -> Result<()> {
        let forms = read(file, src)?;
        let entered = self.enter();
        let mut r = Ok(());
        for f in &forms {
            if let Err(e) = self.val(f, &None) {
                r = Err(e);
                break;
            }
        }
        self.leave(entered);
        r
    }

    /// Reads and evaluates every form in `src`, returning the last value.
    pub fn eval_string(&mut self, file: &str, src: &str) -> Result<Value> {
        let forms = read(file, src)?;
        let entered = self.enter();
        let mut out = Ok(Value::Nil);
        for f in &forms {
            match self.val(f, &None) {
                Ok(v) => out = Ok(v),
                Err(e) => {
                    out = Err(e);
                    break;
                }
            }
        }
        self.leave(entered);
        out
    }

    /// Calls `f` with `args` as a top-level call (budgets start afresh unless a call is already running).
    pub fn apply(&mut self, f: &Value, args: Vec<Value>) -> Result<Value> {
        let entered = self.enter();
        let p = self.call_pos.clone();
        let r = self.apply_at(f, args, &p);
        self.leave(entered);
        r
    }

    /// Calls `f` from inside a builtin (Go's unexported `call`), at the current call position.
    pub fn call(&mut self, f: &Value, args: Vec<Value>) -> Result<Value> {
        let p = self.call_pos.clone();
        self.apply_at(f, args, &p)
    }

    pub(crate) fn pred(&mut self, f: &Value, x: Value) -> Result<bool> {
        Ok(truthy(&self.call(f, vec![x])?))
    }

    fn tick(&mut self) -> Result<()> {
        self.steps += 1;
        if self.max_steps > 0 && self.steps > self.max_steps {
            return Err(Error::budget(format!("stopped after {} steps, the limit for this call", self.max_steps)));
        }
        if self.steps & 127 == 0 {
            if let Some(d) = self.deadline {
                if Instant::now() > d {
                    return Err(Error::budget(format!(
                        "stopped after running longer than {}, the limit for this call",
                        go_duration(self.max_time)
                    )));
                }
            }
        }
        Ok(())
    }

    /// Charges `n` extra steps for expensive host work.
    pub fn charge(&mut self, n: i64) -> Result<()> {
        self.steps += n;
        self.tick()
    }

    /// Every global name, sorted.
    pub fn names(&self) -> Vec<String> {
        let mut out: Vec<String> = self.globals.keys().map(|k| k.to_string()).collect();
        out.sort();
        out
    }

    /// Saves the budget state and marks the interpreter idle, so a host
    /// function can wait without the wait counting against the time budget.
    pub fn suspend(&mut self) -> State {
        let st = State {
            max_steps: self.max_steps,
            max_time: self.max_time,
            steps: self.steps,
            deadline: self.deadline,
            depth: self.depth,
            running: self.running,
            call_pos: self.call_pos.clone(),
            at: Instant::now(),
        };
        self.running = false;
        st
    }

    /// Restores a state saved by [`Interp::suspend`], extending the deadline by the time spent parked.
    pub fn resume(&mut self, st: State) {
        self.max_steps = st.max_steps;
        self.max_time = st.max_time;
        self.steps = st.steps;
        self.depth = st.depth;
        self.running = st.running;
        self.call_pos = st.call_pos;
        self.deadline = st.deadline.map(|d| d + st.at.elapsed());
    }

    pub(crate) fn val(&mut self, f: &Value, e: &Env) -> Result<Value> {
        match self.eval(f, e)? {
            Ev::V(v) => Ok(v),
            Ev::Recur(_) => Err(LispError::at("recur must be in tail position", pos_of(f)).into()),
        }
    }

    fn eval(&mut self, f: &Value, e: &Env) -> Result<Ev> {
        stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, || self.eval_inner(f, e))
    }

    fn eval_inner(&mut self, f: &Value, e: &Env) -> Result<Ev> {
        if let Err(err) = self.tick() {
            return Err(err_at(&pos_of(f), err));
        }
        match f {
            Value::Symbol(s) => self.resolve(s, e).map(Ev::V),
            Value::List(l) => self.eval_list(l, e),
            Value::Vector(x) => {
                let mut out = Vec::with_capacity(x.len());
                for it in x.iter() {
                    out.push(self.val(it, e)?);
                }
                Ok(Ev::V(Value::vector(out)))
            }
            Value::MapLit(x) => {
                let mut m = Map::new();
                for kv in x.items.chunks(2) {
                    let k = self.val(&kv[0], e)?;
                    let v = self.val(&kv[1], e)?;
                    m.insert(k, v);
                }
                Ok(Ev::V(Value::map(m)))
            }
            Value::SetLit(x) => {
                let mut s = Set::default();
                for it in &x.items {
                    s.insert(self.val(it, e)?);
                }
                Ok(Ev::V(Value::Set(Arc::new(s))))
            }
            _ => Ok(Ev::V(f.clone())),
        }
    }

    fn resolve(&mut self, s: &Symbol, e: &Env) -> Result<Value> {
        if let Some(v) = lookup(e, &s.name) {
            return Ok(v);
        }
        if let Some(v) = self.globals.get(&s.name) {
            return Ok(v.clone());
        }
        if special(&s.name).is_some() {
            return Err(LispError::at(
                format!("{} is a special form and cannot be used as a value", s.name),
                s.pos.clone(),
            )
            .into());
        }
        Err(LispError::at(format!("unable to resolve symbol {}", s.name), s.pos.clone()).into())
    }

    fn eval_list(&mut self, l: &Arc<List>, e: &Env) -> Result<Ev> {
        if l.items.is_empty() {
            return Ok(Ev::V(Value::List(Arc::new(List::default()))));
        }
        if let Value::Symbol(s) = &l.items[0] {
            if let Some(sf) = special(&s.name) {
                if lookup(e, &s.name).is_none() {
                    return sf(self, l, e);
                }
            }
        }
        let head = self.val(&l.items[0], e)?;
        let mut args = Vec::with_capacity(l.items.len() - 1);
        for a in &l.items[1..] {
            args.push(self.val(a, e)?);
        }
        self.apply_at(&head, args, &l.pos).map(Ev::V)
    }

    pub(crate) fn apply_at(&mut self, f: &Value, args: Vec<Value>, p: &Pos) -> Result<Value> {
        self.depth += 1;
        let r = stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, || self.apply_inner(f, args, p));
        self.depth -= 1;
        r
    }

    fn apply_inner(&mut self, f: &Value, args: Vec<Value>, p: &Pos) -> Result<Value> {
        if self.depth > MAX_DEPTH {
            return Err(LispError::at(format!("calls nested deeper than {MAX_DEPTH}"), p.clone()).into());
        }
        match f {
            Value::Fn(func) => match self.call_fn(func, args) {
                Ok(v) => Ok(v),
                Err(mut err) => {
                    if let Error::Lisp(le) = &mut err {
                        if le.trace.len() < 20 && !p.is_zero() {
                            le.trace.push(p.clone());
                        }
                    }
                    Err(err_at(p, err))
                }
            },
            Value::Builtin(b) => {
                let saved = std::mem::replace(&mut self.call_pos, p.clone());
                let r = (b.f)(self, &args);
                self.call_pos = saved;
                r.map_err(|err| err_at(p, err))
            }
            Value::Keyword(k) => {
                if args.is_empty() || args.len() > 2 {
                    return Err(LispError::at(
                        format!("a keyword takes 1 or 2 arguments, got {}", args.len()),
                        p.clone(),
                    )
                    .into());
                }
                match get(&args[0], &Value::Keyword(k.clone())) {
                    Some(v) => Ok(v),
                    None if args.len() == 2 => Ok(args[1].clone()),
                    None => Ok(Value::Nil),
                }
            }
            Value::Map(m) => {
                if args.is_empty() || args.len() > 2 {
                    return Err(
                        LispError::at(format!("a map takes 1 or 2 arguments, got {}", args.len()), p.clone()).into()
                    );
                }
                match m.get(&args[0]) {
                    Some(v) => Ok(v.clone()),
                    None if args.len() == 2 => Ok(args[1].clone()),
                    None => Ok(Value::Nil),
                }
            }
            Value::Set(s) => {
                if args.len() != 1 {
                    return Err(LispError::at("a set takes 1 argument", p.clone()).into());
                }
                Ok(if s.has(&args[0]) { args[0].clone() } else { Value::Nil })
            }
            Value::Vector(v) => {
                if args.len() != 1 {
                    return Err(LispError::at("a vector takes 1 argument", p.clone()).into());
                }
                match &args[0] {
                    Value::Int(i) if *i >= 0 && (*i as u64) < v.len() as u64 => Ok(v[*i as usize].clone()),
                    other => Err(LispError::at(
                        format!("index {} is out of range for a vector of {}", pr(other), v.len()),
                        p.clone(),
                    )
                    .into()),
                }
            }
            _ => Err(LispError::at(format!("a {} cannot be called", type_name(f)), p.clone()).into()),
        }
    }

    fn call_fn(&mut self, func: &Arc<Fn>, mut args: Vec<Value>) -> Result<Value> {
        loop {
            let ar = pick(func, args.len()).map_err(|m| Error::Lisp(LispError::at(m, func.pos.clone())))?;
            let ne = new_env(&func.env);
            let name = func.name();
            if !name.is_empty() {
                set(&ne, name, Value::Fn(func.clone()));
            }
            for (i, p) in ar.params.iter().enumerate() {
                self.bind(p, args[i].clone(), &ne)?;
            }
            if let Some(rest_pat) = &ar.rest {
                let rest = if args.len() > ar.params.len() {
                    Value::list(args[ar.params.len()..].to_vec())
                } else {
                    Value::Nil
                };
                self.bind(rest_pat, rest, &ne)?;
            }
            let v = self.body(&ar.body, &Some(ne))?;
            let r = match v {
                Ev::V(v) => return Ok(v),
                Ev::Recur(r) => r,
            };
            args = r;
            if ar.rest.is_some() {
                if args.len() != ar.params.len() + 1 {
                    return Err(LispError::at(
                        format!("recur takes {} arguments here, got {}", ar.params.len() + 1, args.len()),
                        func.pos.clone(),
                    )
                    .into());
                }
                let last = args.pop().unwrap_or_default();
                if let Some(rest) = seq_items(&last) {
                    args.extend(rest.iter().cloned());
                }
            } else if args.len() != ar.params.len() {
                return Err(LispError::at(
                    format!("recur takes {} arguments here, got {}", ar.params.len(), args.len()),
                    func.pos.clone(),
                )
                .into());
            }
        }
    }

    fn body(&mut self, forms: &[Value], e: &Env) -> Result<Ev> {
        let mut v = Ev::V(Value::Nil);
        for (i, f) in forms.iter().enumerate() {
            v = if i == forms.len() - 1 { self.eval(f, e)? } else { Ev::V(self.val(f, e)?) };
        }
        Ok(v)
    }

    fn bind(&mut self, p: &Value, v: Value, e: &Arc<Frame>) -> Result<()> {
        match p {
            Value::Symbol(x) => {
                if x.name.contains('/') && &*x.name != "/" {
                    return Err(
                        LispError::at(format!("cannot bind a qualified name {}", x.name), x.pos.clone()).into()
                    );
                }
                set(e, x.name.clone(), v);
                Ok(())
            }
            Value::Vector(x) => {
                let items = match seq_items(&v) {
                    Some(items) => items.into_owned(),
                    None => return Err(Error::Other(format!("cannot destructure a {} as a sequence", type_name(&v)))),
                };
                let mut i = 0;
                while i < x.len() {
                    if let Value::Symbol(s) = &x[i] {
                        if &*s.name == "&" {
                            if i + 1 >= x.len() {
                                return Err(LispError::at("& needs a name after it", s.pos.clone()).into());
                            }
                            let rest = if i < items.len() { Value::list(items[i..].to_vec()) } else { Value::Nil };
                            self.bind(&x[i + 1], rest, e)?;
                            i += 2;
                            continue;
                        }
                    }
                    if let Value::Keyword(k) = &x[i] {
                        if &*k.0 == "as" {
                            if i + 1 >= x.len() {
                                return Err(Error::msg(":as needs a name after it"));
                            }
                            self.bind(&x[i + 1], v.clone(), e)?;
                            i += 2;
                            continue;
                        }
                    }
                    let item = items.get(i).cloned().unwrap_or_default();
                    self.bind(&x[i], item, e)?;
                    i += 1;
                }
                Ok(())
            }
            Value::MapLit(x) => self.bind_map(&x.items, &x.pos, v, e),
            _ => Err(Error::Other(format!("cannot bind to a {}", type_name(p)))),
        }
    }

    fn bind_map(&mut self, items: &[Value], pos: &Pos, v: Value, e: &Arc<Frame>) -> Result<()> {
        if !v.is_nil() && !matches!(v, Value::Map(_)) {
            return Err(LispError::at(format!("cannot destructure a {} as a map", type_name(&v)), pos.clone()).into());
        }
        let env: Env = Some(e.clone());
        let mut defaults: HashMap<Arc<str>, Value> = HashMap::new();
        for kv in items.chunks(2) {
            if matches!(&kv[0], Value::Keyword(k) if &*k.0 == "or") {
                let d = match &kv[1] {
                    Value::MapLit(d) => d.clone(),
                    _ => return Err(LispError::at(":or takes a map", pos.clone()).into()),
                };
                for dkv in d.items.chunks(2) {
                    let s = match &dkv[0] {
                        Value::Symbol(s) => s.name.clone(),
                        _ => return Err(LispError::at(":or keys must be names", pos.clone()).into()),
                    };
                    let dv = self.val(&dkv[1], &env)?;
                    defaults.insert(s, dv);
                }
            }
        }
        let lookup_key = |name: &str, key: &Value| -> Value {
            match get(&v, key) {
                Some(got) => got,
                None => defaults.get(name).cloned().unwrap_or_default(),
            }
        };
        for kv in items.chunks(2) {
            let (k, val) = (&kv[0], &kv[1]);
            if let Value::Keyword(kw) = k {
                match &*kw.0 {
                    "or" => continue,
                    "as" => {
                        self.bind(val, v.clone(), e)?;
                        continue;
                    }
                    "keys" | "strs" => {
                        let bad = || Error::Lisp(LispError::at(format!(":{} takes a vector of names", kw.0), pos.clone()));
                        let names = match val {
                            Value::Vector(n) => n,
                            _ => return Err(bad()),
                        };
                        for n in names.iter() {
                            let s = match n {
                                Value::Symbol(s) => s,
                                _ => return Err(bad()),
                            };
                            let key =
                                if &*kw.0 == "strs" { Value::Str(s.name.clone()) } else { Value::kw(s.name.clone()) };
                            set(e, s.name.clone(), lookup_key(&s.name, &key));
                        }
                        continue;
                    }
                    other => {
                        return Err(LispError::at(format!("unknown destructuring option :{other}"), pos.clone()).into())
                    }
                }
            }
            let key = quote_data(val);
            let name: &str = match k {
                Value::Symbol(s) => &s.name,
                _ => "",
            };
            let got = lookup_key(name, &key);
            self.bind(k, got, e)?;
        }
        Ok(())
    }

    fn let_env(&mut self, items: &[Value], pos: &Pos, e: &Env, form: &str) -> Result<Arc<Frame>> {
        if items.len() < 2 {
            return Err(LispError::at(format!("expected ({form} [bindings] body)"), pos.clone()).into());
        }
        let bs = match &items[1] {
            Value::Vector(bs) if bs.len() % 2 == 0 => bs.clone(),
            _ => return Err(LispError::at(format!("{form} needs a vector of name and value pairs"), pos.clone()).into()),
        };
        let ne = new_env(e);
        let env: Env = Some(ne.clone());
        for pair in bs.chunks(2) {
            let v = self.val(&pair[1], &env)?;
            self.bind(&pair[0], v, &ne).map_err(|err| err_at(pos, err))?;
        }
        Ok(ne)
    }

    fn make_fn(&mut self, name: &str, forms: &[Value], e: &Env, p: &Pos) -> Result<Value> {
        let bad = || Error::Lisp(LispError::at("a fn needs a parameter vector", p.clone()));
        if forms.is_empty() {
            return Err(bad());
        }
        let wrapped;
        let forms: &[Value] = if matches!(forms[0], Value::Vector(_)) {
            wrapped = [Value::List(Arc::new(List { items: forms.to_vec(), pos: p.clone() }))];
            &wrapped
        } else {
            forms
        };
        let mut arities = Vec::new();
        for f in forms {
            let l = match f {
                Value::List(l) if !l.items.is_empty() => l,
                _ => return Err(bad()),
            };
            let params = match &l.items[0] {
                Value::Vector(v) => v,
                _ => return Err(bad()),
            };
            let mut ar = Arity { params: Vec::new(), rest: None, body: l.items[1..].to_vec() };
            for (i, prm) in params.iter().enumerate() {
                if matches!(prm, Value::Symbol(s) if &*s.name == "&") {
                    if i + 2 != params.len() {
                        return Err(LispError::at("& must come before the last parameter", p.clone()).into());
                    }
                    ar.rest = Some(params[i + 1].clone());
                    break;
                }
                ar.params.push(prm.clone());
            }
            arities.push(ar);
        }
        Ok(Value::Fn(Arc::new(Fn { name: Mutex::new(Arc::from(name)), arities, env: e.clone(), pos: p.clone() })))
    }

    fn define(&mut self, name: &Arc<str>, v: Value, p: &Pos) -> Result<()> {
        if self.builtins.contains(name) {
            return Err(LispError::at(format!("cannot redefine {name}, a built-in"), p.clone()).into());
        }
        self.globals.insert(name.clone(), v);
        Ok(())
    }

    fn test_binding(&mut self, l: &List, e: &Env, form: &str, some: bool) -> Result<Option<Arc<Frame>>> {
        need(l, 3, &format!("({form} [name test] then else?)"))?;
        let bs = match &l.items[1] {
            Value::Vector(bs) if bs.len() == 2 => bs.clone(),
            _ => return Err(LispError::at(format!("{form} needs one name and value pair"), l.pos.clone()).into()),
        };
        let v = self.val(&bs[1], e)?;
        let pass = if some { !v.is_nil() } else { truthy(&v) };
        if !pass {
            return Ok(None);
        }
        let ne = new_env(e);
        self.bind(&bs[0], v, &ne).map_err(|err| err_at(&l.pos, err))?;
        Ok(Some(ne))
    }

    fn if_binding(&mut self, l: &List, e: &Env, form: &str, some: bool) -> Result<Ev> {
        if l.items.len() > 4 {
            return Err(LispError::at(format!("expected ({form} [name test] then else?)"), l.pos.clone()).into());
        }
        match self.test_binding(l, e, form, some)? {
            Some(ne) => self.eval(&l.items[2], &Some(ne)),
            None if l.items.len() == 4 => self.eval(&l.items[3], e),
            None => Ok(Ev::V(Value::Nil)),
        }
    }

    fn when_binding(&mut self, l: &List, e: &Env, form: &str, some: bool) -> Result<Ev> {
        match self.test_binding(l, e, form, some)? {
            Some(ne) => self.body(&l.items[2..], &Some(ne)),
            None => Ok(Ev::V(Value::Nil)),
        }
    }

    fn thread_all(&mut self, l: &List, e: &Env, last: bool) -> Result<Ev> {
        need(l, 2, "(-> x forms)")?;
        let mut x = l.items[1].clone();
        for f in &l.items[2..] {
            x = thread(x, f, last);
        }
        self.eval(&x, e)
    }

    /// Returns `true` when a `:while` stopped the walk (Go's `errStopWhile`).
    fn walk_seq(
        &mut self,
        steps: &[SeqStep],
        e: &Env,
        pos: &Pos,
        each: &mut dyn FnMut(&mut Interp, &Env) -> Result<()>,
    ) -> Result<bool> {
        let s = match steps.first() {
            None => {
                each(self, e)?;
                return Ok(false);
            }
            Some(s) => s,
        };
        match s.kind {
            StepKind::When => {
                let t = self.val(&s.expr, e)?;
                if !truthy(&t) {
                    return Ok(false);
                }
                self.walk_seq(&steps[1..], e, pos, each)
            }
            StepKind::While => {
                let t = self.val(&s.expr, e)?;
                if !truthy(&t) {
                    return Ok(true);
                }
                self.walk_seq(&steps[1..], e, pos, each)
            }
            StepKind::Let => {
                let ne = self.let_env(&[Value::Nil, s.expr.clone()], pos, e, ":let")?;
                self.walk_seq(&steps[1..], &Some(ne), pos, each)
            }
            StepKind::In => {
                let coll = self.val(&s.expr, e)?;
                let items = match seq_items(&coll) {
                    Some(items) => items.into_owned(),
                    None => {
                        return Err(LispError::at(format!("cannot loop over a {}", type_name(&coll)), pos.clone()).into())
                    }
                };
                for it in items {
                    let ne = new_env(e);
                    self.bind(&s.pat, it, &ne).map_err(|err| err_at(pos, err))?;
                    if self.walk_seq(&steps[1..], &Some(ne), pos, each)? {
                        return Ok(false);
                    }
                }
                Ok(false)
            }
        }
    }
}

/// Go's `Duration.String()`.
pub(crate) fn go_duration(d: Duration) -> String {
    let u = d.as_nanos().min(u64::MAX as u128) as u64;
    fn frac(v: u64, prec: u32) -> String {
        let p = 10u64.pow(prec);
        let (int, mut f) = (v / p, v % p);
        if f == 0 {
            return int.to_string();
        }
        let mut digits = prec as usize;
        while f % 10 == 0 {
            f /= 10;
            digits -= 1;
        }
        format!("{int}.{f:0digits$}")
    }
    if u < 1_000_000_000 {
        return match u {
            0 => "0s".into(),
            1..=999 => format!("{u}ns"),
            1_000..=999_999 => format!("{}µs", frac(u, 3)),
            _ => format!("{}ms", frac(u, 6)),
        };
    }
    let secs = u / 1_000_000_000;
    let s = frac(u % 60_000_000_000, 9);
    let (m, h) = ((secs / 60) % 60, secs / 3600);
    if h > 0 {
        format!("{h}h{m}m{s}s")
    } else if secs >= 60 {
        format!("{m}m{s}s")
    } else {
        format!("{s}s")
    }
}

fn pick(func: &Fn, n: usize) -> std::result::Result<&Arity, String> {
    if let Some(a) = func.arities.iter().find(|a| a.rest.is_none() && a.params.len() == n) {
        return Ok(a);
    }
    if let Some(a) = func.arities.iter().find(|a| a.rest.is_some() && n >= a.params.len()) {
        return Ok(a);
    }
    let name = func.name();
    let name = if name.is_empty() { "fn" } else { &name };
    Err(format!("{name} called with {n} arguments, which it does not take"))
}

pub(crate) fn pos_of(f: &Value) -> Pos {
    match f {
        Value::List(l) => l.pos.clone(),
        Value::Symbol(s) => s.pos.clone(),
        Value::MapLit(l) | Value::SetLit(l) => l.pos.clone(),
        _ => Pos::default(),
    }
}

/// Turns reader literals into data without evaluating anything.
pub(crate) fn quote_data(f: &Value) -> Value {
    stacker::maybe_grow(32 * 1024, 1024 * 1024, || match f {
        Value::MapLit(x) => {
            let mut m = Map::new();
            for kv in x.items.chunks(2) {
                m.insert(quote_data(&kv[0]), quote_data(&kv[1]));
            }
            Value::map(m)
        }
        Value::SetLit(x) => Value::set(x.items.iter().map(quote_data)),
        Value::Vector(x) => Value::vector(x.iter().map(quote_data).collect()),
        Value::List(x) => {
            Value::List(Arc::new(List { items: x.items.iter().map(quote_data).collect(), pos: x.pos.clone() }))
        }
        _ => f.clone(),
    })
}

fn need(l: &List, min: usize, shape: &str) -> Result<()> {
    if l.items.len() < min {
        return Err(LispError::at(format!("expected {shape}"), l.pos.clone()).into());
    }
    Ok(())
}

type Special = fn(&mut Interp, &Arc<List>, &Env) -> Result<Ev>;

const SPECIAL_NAMES: &[&str] = &[
    "quote", "if", "if-not", "do", "let", "let*", "fn", "fn*", "def", "defn", "defn-", "when", "when-not", "cond", "and",
    "or", "if-let", "when-let", "if-some", "when-some", "->", "->>", "cond->", "cond->>", "some->", "some->>", "case",
    "doseq", "dotimes", "for", "loop", "recur", "comment", "try",
];

/// The names of every special form, sorted.
pub fn special_forms() -> Vec<String> {
    let mut out: Vec<String> = SPECIAL_NAMES.iter().map(|s| s.to_string()).collect();
    out.sort();
    out
}

fn special(name: &str) -> Option<Special> {
    Some(match name {
        "quote" => sf_quote,
        "if" => sf_if,
        "if-not" => sf_if_not,
        "do" => sf_do,
        "let" | "let*" => sf_let,
        "fn" | "fn*" => sf_fn,
        "def" => sf_def,
        "defn" | "defn-" => sf_defn,
        "when" => sf_when,
        "when-not" => sf_when_not,
        "cond" => sf_cond,
        "and" => sf_and,
        "or" => sf_or,
        "if-let" => |i, l, e| i.if_binding(l, e, "if-let", false),
        "if-some" => |i, l, e| i.if_binding(l, e, "if-some", true),
        "when-let" => |i, l, e| i.when_binding(l, e, "when-let", false),
        "when-some" => |i, l, e| i.when_binding(l, e, "when-some", true),
        "->" => |i, l, e| i.thread_all(l, e, false),
        "->>" => |i, l, e| i.thread_all(l, e, true),
        "cond->" | "cond->>" => sf_cond_thread,
        "some->" | "some->>" => sf_some_thread,
        "case" => sf_case,
        "doseq" => sf_doseq,
        "dotimes" => sf_dotimes,
        "for" => sf_for,
        "loop" => sf_loop,
        "recur" => sf_recur,
        "comment" => |_, _, _| Ok(Ev::V(Value::Nil)),
        "try" => sf_try,
        _ => return None,
    })
}

fn head_name(l: &List) -> &str {
    match &l.items[0] {
        Value::Symbol(s) => &s.name,
        _ => "",
    }
}

fn sf_quote(_: &mut Interp, l: &Arc<List>, _: &Env) -> Result<Ev> {
    if l.items.len() != 2 {
        return Err(LispError::at("expected (quote form)", l.pos.clone()).into());
    }
    Ok(Ev::V(quote_data(&l.items[1])))
}

fn sf_if_impl(i: &mut Interp, l: &Arc<List>, e: &Env, form: &str, want: bool) -> Result<Ev> {
    if l.items.len() < 3 || l.items.len() > 4 {
        return Err(LispError::at(format!("expected ({form} test then else?)"), l.pos.clone()).into());
    }
    let t = i.val(&l.items[1], e)?;
    if truthy(&t) == want {
        return i.eval(&l.items[2], e);
    }
    if l.items.len() == 4 {
        return i.eval(&l.items[3], e);
    }
    Ok(Ev::V(Value::Nil))
}

fn sf_if(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    sf_if_impl(i, l, e, "if", true)
}

fn sf_if_not(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    sf_if_impl(i, l, e, "if-not", false)
}

fn sf_do(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    i.body(&l.items[1..], e)
}

fn sf_let(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    let ne = i.let_env(&l.items, &l.pos, e, "let")?;
    i.body(&l.items[2..], &Some(ne))
}

fn sf_loop(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    let mut ne = i.let_env(&l.items, &l.pos, e, "loop")?;
    let bs = match &l.items[1] {
        Value::Vector(bs) => bs.clone(),
        _ => unreachable!("let_env checked the binding vector"),
    };
    loop {
        let r = match i.body(&l.items[2..], &Some(ne))? {
            Ev::V(v) => return Ok(Ev::V(v)),
            Ev::Recur(r) => r,
        };
        if r.len() != bs.len() / 2 {
            return Err(LispError::at(
                format!("recur takes {} arguments in this loop, got {}", bs.len() / 2, r.len()),
                l.pos.clone(),
            )
            .into());
        }
        ne = new_env(e);
        for (k, a) in r.into_iter().enumerate() {
            i.bind(&bs[2 * k], a, &ne).map_err(|err| err_at(&l.pos, err))?;
        }
    }
}

fn sf_recur(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    let mut args = Vec::with_capacity(l.items.len() - 1);
    for a in &l.items[1..] {
        args.push(i.val(a, e)?);
    }
    Ok(Ev::Recur(args))
}

fn sf_fn(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    let mut forms = &l.items[1..];
    let mut name: &str = "";
    if let Some(Value::Symbol(s)) = forms.first() {
        name = &s.name;
        forms = &forms[1..];
    }
    i.make_fn(name, forms, e, &l.pos).map(Ev::V)
}

fn def_name(l: &List, form: &str) -> Result<Arc<str>> {
    if l.items.len() < 2 {
        return Err(LispError::at(format!("expected ({form} name ...)"), l.pos.clone()).into());
    }
    let s = match &l.items[1] {
        Value::Symbol(s) => s,
        _ => return Err(LispError::at(format!("{form} needs a name"), l.pos.clone()).into()),
    };
    if s.name.contains('/') {
        return Err(LispError::at(
            format!("cannot define {}; names with / belong to Switchboard", s.name),
            s.pos.clone(),
        )
        .into());
    }
    Ok(s.name.clone())
}

fn sf_def(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    let name = def_name(l, "def")?;
    let mut rest = &l.items[2..];
    if rest.len() == 2 && matches!(rest[0], Value::Str(_)) {
        rest = &rest[1..];
    }
    if rest.len() != 1 {
        return Err(LispError::at("expected (def name value)", l.pos.clone()).into());
    }
    let v = i.val(&rest[0], e)?;
    if let Value::Fn(f) = &v {
        let mut n = f.name.lock();
        if n.is_empty() {
            *n = name.clone();
        }
    }
    i.define(&name, v, &l.pos)?;
    Ok(Ev::V(Value::Nil))
}

fn sf_defn(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    let name = def_name(l, "defn")?;
    let mut forms = &l.items[2..];
    if matches!(forms.first(), Some(Value::Str(_))) {
        forms = &forms[1..];
    }
    if matches!(forms.first(), Some(Value::MapLit(_))) {
        forms = &forms[1..];
    }
    let f = i.make_fn(&name, forms, e, &l.pos)?;
    i.define(&name, f, &l.pos)?;
    Ok(Ev::V(Value::Nil))
}

fn sf_when_impl(i: &mut Interp, l: &Arc<List>, e: &Env, form: &str, want: bool) -> Result<Ev> {
    need(l, 2, &format!("({form} test body)"))?;
    let t = i.val(&l.items[1], e)?;
    if truthy(&t) != want {
        return Ok(Ev::V(Value::Nil));
    }
    i.body(&l.items[2..], e)
}

fn sf_when(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    sf_when_impl(i, l, e, "when", true)
}

fn sf_when_not(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    sf_when_impl(i, l, e, "when-not", false)
}

fn sf_cond(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    let cl = &l.items[1..];
    if cl.len() % 2 != 0 {
        return Err(LispError::at("cond needs test and expression pairs", l.pos.clone()).into());
    }
    for pair in cl.chunks(2) {
        if matches!(&pair[0], Value::Keyword(k) if &*k.0 == "else") {
            return i.eval(&pair[1], e);
        }
        let t = i.val(&pair[0], e)?;
        if truthy(&t) {
            return i.eval(&pair[1], e);
        }
    }
    Ok(Ev::V(Value::Nil))
}

fn sf_and(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    let mut v = Value::Bool(true);
    for f in &l.items[1..] {
        v = i.val(f, e)?;
        if !truthy(&v) {
            return Ok(Ev::V(v));
        }
    }
    Ok(Ev::V(v))
}

fn sf_or(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    let mut v = Value::Nil;
    for f in &l.items[1..] {
        v = i.val(f, e)?;
        if truthy(&v) {
            return Ok(Ev::V(v));
        }
    }
    Ok(Ev::V(v))
}

fn thread(x: Value, form: &Value, last: bool) -> Value {
    if let Value::List(f) = form {
        if f.items.is_empty() {
            return Value::list(vec![form.clone(), x]);
        }
        let mut items = Vec::with_capacity(f.items.len() + 1);
        items.push(f.items[0].clone());
        if last {
            items.extend(f.items[1..].iter().cloned());
            items.push(x);
        } else {
            items.push(x);
            items.extend(f.items[1..].iter().cloned());
        }
        return Value::List(Arc::new(List { items, pos: f.pos.clone() }));
    }
    Value::List(Arc::new(List { items: vec![form.clone(), x], pos: pos_of(form) }))
}

fn quoted(v: Value) -> Value {
    Value::list(vec![Value::sym("quote"), v])
}

fn sf_some_thread(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    need(l, 2, "(some-> x forms)")?;
    let last = head_name(l) == "some->>";
    let mut v = i.val(&l.items[1], e)?;
    for f in &l.items[2..] {
        if v.is_nil() {
            return Ok(Ev::V(Value::Nil));
        }
        v = i.val(&thread(quoted(v), f, last), e)?;
    }
    Ok(Ev::V(v))
}

fn sf_cond_thread(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    need(l, 2, "(cond-> x test form ...)")?;
    let last = head_name(l) == "cond->>";
    let cl = &l.items[2..];
    if cl.len() % 2 != 0 {
        return Err(LispError::at("cond-> needs test and form pairs", l.pos.clone()).into());
    }
    let mut v = i.val(&l.items[1], e)?;
    for pair in cl.chunks(2) {
        let t = i.val(&pair[0], e)?;
        if truthy(&t) {
            v = i.val(&thread(quoted(v), &pair[1], last), e)?;
        }
    }
    Ok(Ev::V(v))
}

fn sf_case(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    need(l, 2, "(case x k v ... default?)")?;
    let v = i.val(&l.items[1], e)?;
    let cl = &l.items[2..];
    let mut k = 0;
    while k + 1 < cl.len() {
        if let Value::List(group) = &cl[k] {
            if group.items.iter().any(|g| equal(&quote_data(g), &v)) {
                return i.eval(&cl[k + 1], e);
            }
        } else if equal(&quote_data(&cl[k]), &v) {
            return i.eval(&cl[k + 1], e);
        }
        k += 2;
    }
    if cl.len() % 2 == 1 {
        return i.eval(&cl[cl.len() - 1], e);
    }
    Err(LispError::at(format!("no case matches {}", pr(&v)), l.pos.clone()).into())
}

#[derive(Clone, Copy)]
enum StepKind {
    In,
    When,
    While,
    Let,
}

struct SeqStep {
    kind: StepKind,
    pat: Value,
    expr: Value,
}

fn seq_steps(l: &List, form: &str) -> Result<Vec<SeqStep>> {
    need(l, 2, &format!("({form} [x xs] body)"))?;
    let bs = match &l.items[1] {
        Value::Vector(bs) if bs.len() % 2 == 0 => bs.clone(),
        _ => {
            return Err(LispError::at(format!("{form} needs a vector of name and collection pairs"), l.pos.clone()).into())
        }
    };
    let mut out = Vec::new();
    for pair in bs.chunks(2) {
        if let Value::Keyword(k) = &pair[0] {
            let kind = match &*k.0 {
                "when" => StepKind::When,
                "while" => StepKind::While,
                "let" => StepKind::Let,
                other => return Err(LispError::at(format!("{form} does not take :{other}"), l.pos.clone()).into()),
            };
            out.push(SeqStep { kind, pat: Value::Nil, expr: pair[1].clone() });
            continue;
        }
        out.push(SeqStep { kind: StepKind::In, pat: pair[0].clone(), expr: pair[1].clone() });
    }
    Ok(out)
}

fn stop_err(stopped: bool) -> Result<()> {
    if stopped {
        // Go leaks errStopWhile when a :while is not inside any binding.
        return Err(Error::msg("stop"));
    }
    Ok(())
}

fn sf_doseq(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    let steps = seq_steps(l, "doseq")?;
    let body = &l.items[2..];
    let stopped = i.walk_seq(&steps, e, &l.pos, &mut |i, ne| i.body(body, ne).map(|_| ()))?;
    stop_err(stopped)?;
    Ok(Ev::V(Value::Nil))
}

fn sf_for(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    let steps = seq_steps(l, "for")?;
    if l.items.len() != 3 {
        return Err(LispError::at("for takes one body form", l.pos.clone()).into());
    }
    let body = &l.items[2];
    let mut out = Vec::new();
    let stopped = i.walk_seq(&steps, e, &l.pos, &mut |i, ne| {
        out.push(i.val(body, ne)?);
        check_size(out.len())
    })?;
    stop_err(stopped)?;
    Ok(Ev::V(Value::vector(out)))
}

fn sf_dotimes(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    need(l, 2, "(dotimes [i n] body)")?;
    let bs = match &l.items[1] {
        Value::Vector(bs) if bs.len() == 2 => bs.clone(),
        _ => return Err(LispError::at("dotimes needs [name count]", l.pos.clone()).into()),
    };
    let n = i.val(&bs[1], e)?;
    let c = match n {
        Value::Int(c) => c,
        _ => return Err(LispError::at("dotimes needs a whole number count", l.pos.clone()).into()),
    };
    for k in 0..c.max(0) {
        let ne = new_env(e);
        i.bind(&bs[0], Value::Int(k), &ne)?;
        i.body(&l.items[2..], &Some(ne))?;
    }
    Ok(Ev::V(Value::Nil))
}

fn sf_try(i: &mut Interp, l: &Arc<List>, e: &Env) -> Result<Ev> {
    let mut body = &l.items[1..];
    let mut catch: Option<Arc<List>> = None;
    if let Some(Value::List(c)) = body.last() {
        if c.items.len() >= 3 && matches!(&c.items[0], Value::Symbol(s) if &*s.name == "catch") {
            catch = Some(c.clone());
            body = &body[..body.len() - 1];
        }
    }
    let err = match i.body(body, e) {
        Ok(Ev::V(v)) => return Ok(Ev::V(v)),
        Ok(Ev::Recur(_)) => return Err(LispError::at("recur cannot cross try", l.pos.clone()).into()),
        Err(err) => err,
    };
    let catch = match catch {
        Some(c) if !err.is_budget() => c,
        _ => return Err(err),
    };
    let (msg, data) = match &err {
        Error::Lisp(le) => (le.msg.clone(), le.data.clone()),
        other => (other.to_string(), Value::Nil),
    };
    let ne = new_env(e);
    let m = Map::of([(Value::kw("message"), Value::from(msg)), (Value::kw("data"), data)]);
    i.bind(&catch.items[2], Value::map(m), &ne)?;
    i.body(&catch.items[3..], &Some(ne))
}
