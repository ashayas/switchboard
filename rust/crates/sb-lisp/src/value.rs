//! Value representation (port of `lisp/value.go`).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use parking_lot::Mutex;

use crate::error::Result;
use crate::eval::{Env, Interp};
use crate::print::pr;

/// A source position. `line == 0` means "no line" (only the file is known).
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Pos {
    pub file: Arc<str>,
    pub line: usize,
    pub col: usize,
}

impl Default for Pos {
    fn default() -> Self {
        Pos { file: Arc::from(""), line: 0, col: 0 }
    }
}

impl Pos {
    pub fn new(file: impl Into<Arc<str>>, line: usize, col: usize) -> Pos {
        Pos { file: file.into(), line, col }
    }

    /// True for the zero position (Go's `Pos{}`).
    pub fn is_zero(&self) -> bool {
        self.file.is_empty() && self.line == 0 && self.col == 0
    }
}

impl fmt::Display for Pos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            return f.write_str(&self.file);
        }
        write!(f, "{}:{}:{}", self.file, self.line, self.col)
    }
}

impl fmt::Debug for Pos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Pos({self})")
    }
}

/// A keyword such as `:id`; the stored name has no leading colon.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Keyword(pub Arc<str>);

impl Keyword {
    pub fn new(name: impl Into<Arc<str>>) -> Keyword {
        Keyword(name.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Keyword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for Keyword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, ":{}", self.0)
    }
}

impl From<&str> for Keyword {
    fn from(s: &str) -> Self {
        Keyword(Arc::from(s))
    }
}

impl From<String> for Keyword {
    fn from(s: String) -> Self {
        Keyword(Arc::from(s))
    }
}

/// A symbol with the position it was read at.
#[derive(Clone)]
pub struct Symbol {
    pub name: Arc<str>,
    pub pos: Pos,
}

impl Symbol {
    pub fn new(name: impl Into<Arc<str>>) -> Symbol {
        Symbol { name: name.into(), pos: Pos::default() }
    }
    pub fn at(name: impl Into<Arc<str>>, pos: Pos) -> Symbol {
        Symbol { name: name.into(), pos }
    }
}

impl fmt::Debug for Symbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)
    }
}

/// A list: code forms read from source carry their position.
#[derive(Clone, Default)]
pub struct List {
    pub items: Vec<Value>,
    pub pos: Pos,
}

impl List {
    pub fn new(items: Vec<Value>) -> List {
        List { items, pos: Pos::default() }
    }
}

/// Vectors are plain item vectors (wrapped in an `Arc` inside [`Value`]).
pub type Vector = Vec<Value>;

/// A hashing key that mirrors Go's `hashKey`: scalar values hash by value
/// (with integral floats folded onto integers); everything else by its printed form.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) enum HKey {
    Nil,
    Bool(bool),
    Int(i64),
    Float(u64),
    Str(Arc<str>),
    Kw(Arc<str>),
    Composite(String),
}

pub(crate) fn hash_key(k: &Value) -> HKey {
    match k {
        Value::Nil => HKey::Nil,
        Value::Bool(b) => HKey::Bool(*b),
        Value::Int(i) => HKey::Int(*i),
        Value::Str(s) => HKey::Str(s.clone()),
        Value::Keyword(k) => HKey::Kw(k.0.clone()),
        Value::Float(f) => {
            let f = *f;
            if f == (f as i64) as f64 {
                HKey::Int(f as i64)
            } else {
                HKey::Float(f.to_bits())
            }
        }
        other => HKey::Composite(pr(other)),
    }
}

/// An insertion-ordered persistent-style map. Mutating helpers return new maps.
#[derive(Clone, Default)]
pub struct Map {
    keys: Vec<Value>,
    vals: HashMap<HKey, Value>,
}

impl Map {
    pub fn new() -> Map {
        Map::default()
    }

    /// Builds a map from key/value pairs; later duplicates overwrite earlier values
    /// but keep the first key's position (Go's `MapOf`).
    pub fn of<K: Into<Value>, V: Into<Value>>(kv: impl IntoIterator<Item = (K, V)>) -> Map {
        let mut m = Map::new();
        for (k, v) in kv {
            m.insert(k.into(), v.into());
        }
        m
    }

    /// Builds a map from a flat `k1 v1 k2 v2 ...` list; an odd trailing item is ignored.
    pub fn from_flat(kv: &[Value]) -> Map {
        let mut m = Map::new();
        let mut i = 0;
        while i + 1 < kv.len() {
            m.insert(kv[i].clone(), kv[i + 1].clone());
            i += 2;
        }
        m
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn get(&self, k: &Value) -> Option<&Value> {
        self.vals.get(&hash_key(k))
    }

    /// Shorthand for `get(&Value::kw(name))`.
    pub fn get_kw(&self, name: &str) -> Option<&Value> {
        self.vals.get(&HKey::Kw(Arc::from(name)))
    }

    pub fn contains_key(&self, k: &Value) -> bool {
        self.vals.contains_key(&hash_key(k))
    }

    /// Keys in insertion order.
    pub fn keys(&self) -> &[Value] {
        &self.keys
    }

    /// Values in key insertion order.
    pub fn vals(&self) -> impl Iterator<Item = &Value> {
        self.keys.iter().map(move |k| self.get(k).expect("map key without value"))
    }

    /// Entries in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&Value, &Value)> {
        self.keys.iter().map(move |k| (k, self.get(k).expect("map key without value")))
    }

    /// In-place insert (Go's unexported `set`): new keys go to the end, existing
    /// keys keep their position.
    pub fn insert(&mut self, k: Value, v: Value) {
        let h = hash_key(&k);
        if !self.vals.contains_key(&h) {
            self.keys.push(k);
        }
        self.vals.insert(h, v);
    }

    /// Returns a copy with `k` set to `v`.
    pub fn assoc(&self, k: impl Into<Value>, v: impl Into<Value>) -> Map {
        let mut out = self.clone();
        out.insert(k.into(), v.into());
        out
    }

    /// Returns a copy without `k`.
    pub fn dissoc(&self, k: &Value) -> Map {
        let mut out = self.clone();
        let h = hash_key(k);
        if out.vals.remove(&h).is_none() {
            return out;
        }
        if let Some(i) = out.keys.iter().position(|x| hash_key(x) == h) {
            out.keys.remove(i);
        }
        out
    }
}

/// An insertion-ordered set.
#[derive(Clone, Default)]
pub struct Set {
    keys: Vec<Value>,
    has: HashSet<HKey>,
}

impl Set {
    pub fn new<I: IntoIterator<Item = Value>>(items: I) -> Set {
        let mut s = Set::default();
        for x in items {
            s.insert(x);
        }
        s
    }

    /// Adds `x` in place (Go's unexported `add`).
    pub fn insert(&mut self, x: Value) {
        if self.has.insert(hash_key(&x)) {
            self.keys.push(x);
        }
    }

    pub fn items(&self) -> &[Value] {
        &self.keys
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn has(&self, x: &Value) -> bool {
        self.has.contains(&hash_key(x))
    }

    /// Returns a copy with `xs` added.
    pub fn conj(&self, xs: &[Value]) -> Set {
        let mut out = Set::new(self.keys.iter().cloned());
        for x in xs {
            out.insert(x.clone());
        }
        out
    }
}

/// A compiled regular expression (`#"..."`).
pub struct Regex {
    pub re: regex::Regex,
}

impl Regex {
    pub fn new(src: &str) -> std::result::Result<Regex, regex::Error> {
        Ok(Regex { re: regex::Regex::new(src)? })
    }
    pub fn as_str(&self) -> &str {
        self.re.as_str()
    }
}

/// A mutable cell (`atom`).
#[derive(Default)]
pub struct Atom {
    val: Mutex<Value>,
}

impl Atom {
    pub fn new(v: Value) -> Atom {
        Atom { val: Mutex::new(v) }
    }
    pub fn get(&self) -> Value {
        self.val.lock().clone()
    }
    pub fn set(&self, v: Value) {
        *self.val.lock() = v;
    }
}

pub(crate) struct Arity {
    pub(crate) params: Vec<Value>,
    pub(crate) rest: Option<Value>,
    pub(crate) body: Vec<Value>,
}

/// A closure defined in Lisp.
pub struct Fn {
    pub(crate) name: Mutex<Arc<str>>,
    pub(crate) arities: Vec<Arity>,
    pub(crate) env: Env,
    pub pos: Pos,
}

impl Fn {
    /// The function's name, or "" when anonymous.
    pub fn name(&self) -> Arc<str> {
        self.name.lock().clone()
    }
}

/// The signature of host functions.
pub type BuiltinFn = Arc<dyn std::ops::Fn(&mut Interp, &[Value]) -> Result<Value> + Send + Sync>;

/// A function implemented in Rust.
pub struct Builtin {
    pub name: String,
    pub f: BuiltinFn,
}

impl Builtin {
    pub fn new(
        name: impl Into<String>,
        f: impl std::ops::Fn(&mut Interp, &[Value]) -> Result<Value> + Send + Sync + 'static,
    ) -> Builtin {
        Builtin { name: name.into(), f: Arc::new(f) }
    }
}

/// An opaque host value (Go code may store any value in a Lisp slot).
/// Equality is identity; `pr` uses [`Native::display`] if it returns `Some`.
pub trait Native: Send + Sync + 'static {
    /// What `type_name` reports (Go reports the `%T` of the value).
    fn type_name(&self) -> String;
    /// Go's `String()` method, if the value has one.
    fn display(&self) -> Option<String> {
        None
    }
    fn as_any(&self) -> &dyn std::any::Any;
}

/// A reader-only literal (`{...}` or `#{...}` before evaluation).
pub struct Lit {
    pub items: Vec<Value>,
    pub pos: Pos,
}

/// A Lisp value. Cloning is cheap (reference counted).
#[derive(Clone, Default)]
pub enum Value {
    #[default]
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Arc<str>),
    Keyword(Keyword),
    Symbol(Symbol),
    List(Arc<List>),
    Vector(Arc<Vector>),
    Map(Arc<Map>),
    Set(Arc<Set>),
    Regex(Arc<Regex>),
    Atom(Arc<Atom>),
    Fn(Arc<Fn>),
    Builtin(Arc<Builtin>),
    Native(Arc<dyn Native>),
    /// An unevaluated `{...}` form as produced by the reader.
    MapLit(Arc<Lit>),
    /// An unevaluated `#{...}` form as produced by the reader.
    SetLit(Arc<Lit>),
}

impl Value {
    pub fn kw(name: impl Into<Arc<str>>) -> Value {
        Value::Keyword(Keyword(name.into()))
    }
    pub fn str(s: impl Into<Arc<str>>) -> Value {
        Value::Str(s.into())
    }
    pub fn sym(name: impl Into<Arc<str>>) -> Value {
        Value::Symbol(Symbol::new(name))
    }
    pub fn list(items: Vec<Value>) -> Value {
        Value::List(Arc::new(List::new(items)))
    }
    pub fn vector(items: Vec<Value>) -> Value {
        Value::Vector(Arc::new(items))
    }
    pub fn map(m: Map) -> Value {
        Value::Map(Arc::new(m))
    }
    pub fn set(items: impl IntoIterator<Item = Value>) -> Value {
        Value::Set(Arc::new(Set::new(items)))
    }
    pub fn atom(v: Value) -> Value {
        Value::Atom(Arc::new(Atom::new(v)))
    }
    pub fn builtin(
        name: impl Into<String>,
        f: impl std::ops::Fn(&mut Interp, &[Value]) -> Result<Value> + Send + Sync + 'static,
    ) -> Value {
        Value::Builtin(Arc::new(Builtin::new(name, f)))
    }
    pub fn native(n: impl Native) -> Value {
        Value::Native(Arc::new(n))
    }

    pub fn is_nil(&self) -> bool {
        matches!(self, Value::Nil)
    }
    pub fn is_fn(&self) -> bool {
        matches!(self, Value::Fn(_) | Value::Builtin(_))
    }
    pub fn truthy(&self) -> bool {
        truthy(self)
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Value::Int(i) => Some(*i),
            _ => None,
        }
    }
    /// Ints and floats as f64.
    pub fn as_f64(&self) -> Option<f64> {
        to_float(self)
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_keyword(&self) -> Option<&str> {
        match self {
            Value::Keyword(k) => Some(&k.0),
            _ => None,
        }
    }
    pub fn as_symbol(&self) -> Option<&Symbol> {
        match self {
            Value::Symbol(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_map(&self) -> Option<&Arc<Map>> {
        match self {
            Value::Map(m) => Some(m),
            _ => None,
        }
    }
    pub fn as_vector(&self) -> Option<&Arc<Vector>> {
        match self {
            Value::Vector(v) => Some(v),
            _ => None,
        }
    }
    pub fn as_list(&self) -> Option<&Arc<List>> {
        match self {
            Value::List(l) => Some(l),
            _ => None,
        }
    }
    pub fn as_set(&self) -> Option<&Arc<Set>> {
        match self {
            Value::Set(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_atom(&self) -> Option<&Arc<Atom>> {
        match self {
            Value::Atom(a) => Some(a),
            _ => None,
        }
    }
    pub fn as_regex(&self) -> Option<&Arc<Regex>> {
        match self {
            Value::Regex(r) => Some(r),
            _ => None,
        }
    }
    pub fn as_native<T: 'static>(&self) -> Option<&T> {
        match self {
            Value::Native(n) => n.as_any().downcast_ref::<T>(),
            _ => None,
        }
    }
    /// The items of a list, vector, set, map (as `[k v]` vectors), string (as
    /// one-letter strings) or nil (empty). `None` for anything else.
    pub fn seq_items(&self) -> Option<Cow<'_, [Value]>> {
        seq_items(self)
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&pr(self))
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&pr(self))
    }
}

/// Lisp equality (`=`), so `Value::Int(1) == Value::Float(1.0)`.
impl PartialEq for Value {
    fn eq(&self, other: &Value) -> bool {
        equal(self, other)
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Value::Bool(b)
    }
}
impl From<i64> for Value {
    fn from(i: i64) -> Self {
        Value::Int(i)
    }
}
impl From<i32> for Value {
    fn from(i: i32) -> Self {
        Value::Int(i as i64)
    }
}
impl From<u32> for Value {
    fn from(i: u32) -> Self {
        Value::Int(i as i64)
    }
}
impl From<usize> for Value {
    fn from(i: usize) -> Self {
        Value::Int(i as i64)
    }
}
impl From<f64> for Value {
    fn from(f: f64) -> Self {
        Value::Float(f)
    }
}
impl From<f32> for Value {
    fn from(f: f32) -> Self {
        Value::Float(f as f64)
    }
}
impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Value::Str(Arc::from(s))
    }
}
impl From<String> for Value {
    fn from(s: String) -> Self {
        Value::Str(Arc::from(s))
    }
}
impl From<&String> for Value {
    fn from(s: &String) -> Self {
        Value::Str(Arc::from(s.as_str()))
    }
}
impl From<Arc<str>> for Value {
    fn from(s: Arc<str>) -> Self {
        Value::Str(s)
    }
}
impl From<Keyword> for Value {
    fn from(k: Keyword) -> Self {
        Value::Keyword(k)
    }
}
impl From<Symbol> for Value {
    fn from(s: Symbol) -> Self {
        Value::Symbol(s)
    }
}
impl From<Map> for Value {
    fn from(m: Map) -> Self {
        Value::Map(Arc::new(m))
    }
}
impl From<Arc<Map>> for Value {
    fn from(m: Arc<Map>) -> Self {
        Value::Map(m)
    }
}
impl From<Set> for Value {
    fn from(s: Set) -> Self {
        Value::Set(Arc::new(s))
    }
}
impl From<List> for Value {
    fn from(l: List) -> Self {
        Value::List(Arc::new(l))
    }
}
impl From<Vec<Value>> for Value {
    fn from(v: Vec<Value>) -> Self {
        Value::Vector(Arc::new(v))
    }
}
impl From<Builtin> for Value {
    fn from(b: Builtin) -> Self {
        Value::Builtin(Arc::new(b))
    }
}
impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(o: Option<T>) -> Self {
        o.map_or(Value::Nil, Into::into)
    }
}

/// Builds a [`Map`] with keyword keys: `kw_map!{"title" => t, "n" => 1}`.
#[macro_export]
macro_rules! kw_map {
    ($($k:expr => $v:expr),* $(,)?) => {{
        let mut m = $crate::Map::new();
        $( m.insert($crate::Value::kw($k), $crate::Value::from($v)); )*
        m
    }};
}

/// Go's `Truthy`: only nil and false are false.
pub fn truthy(v: &Value) -> bool {
    !matches!(v, Value::Nil | Value::Bool(false))
}

/// Go's `TypeName`.
pub fn type_name(v: &Value) -> String {
    match v {
        Value::Nil => "nil",
        Value::Bool(_) => "boolean",
        Value::Int(_) | Value::Float(_) => "number",
        Value::Str(_) => "string",
        Value::Keyword(_) => "keyword",
        Value::Symbol(_) => "symbol",
        Value::List(_) => "list",
        Value::Vector(_) => "vector",
        Value::Map(_) => "map",
        Value::Set(_) => "set",
        Value::Fn(_) | Value::Builtin(_) => "function",
        Value::Regex(_) => "regex",
        Value::Atom(_) => "atom",
        Value::MapLit(_) => "*lisp.mapLit",
        Value::SetLit(_) => "*lisp.setLit",
        Value::Native(n) => return n.type_name(),
    }
    .to_string()
}

/// Go's `Equal`.
pub fn equal(a: &Value, b: &Value) -> bool {
    stacker::maybe_grow(32 * 1024, 1024 * 1024, || equal_inner(a, b))
}

fn equal_inner(a: &Value, b: &Value) -> bool {
    match a {
        Value::Int(_) | Value::Float(_) => {
            return match (to_float(a), to_float(b)) {
                (Some(x), Some(y)) => x == y,
                _ => false,
            };
        }
        Value::List(_) | Value::Vector(_) => {
            let xs = match seq_items(b) {
                Some(xs) => xs,
                None => return false,
            };
            if matches!(b, Value::Map(_) | Value::Set(_)) {
                return false;
            }
            let ys = seq_items(a).unwrap_or_default();
            if xs.len() != ys.len() {
                return false;
            }
            return ys.iter().zip(xs.iter()).all(|(y, x)| equal(y, x));
        }
        Value::Map(x) => {
            let y = match b {
                Value::Map(y) => y,
                _ => return false,
            };
            if x.len() != y.len() {
                return false;
            }
            return x.iter().all(|(k, xv)| match y.get(k) {
                Some(yv) => equal(xv, yv),
                None => false,
            });
        }
        Value::Set(x) => {
            let y = match b {
                Value::Set(y) => y,
                _ => return false,
            };
            return x.len() == y.len() && x.items().iter().all(|k| y.has(k));
        }
        Value::Symbol(x) => {
            return matches!(b, Value::Symbol(y) if x.name == y.name);
        }
        Value::Regex(x) => {
            return matches!(b, Value::Regex(y) if x.as_str() == y.as_str());
        }
        _ => {}
    }
    if matches!(
        b,
        Value::Symbol(_) | Value::List(_) | Value::Vector(_) | Value::Map(_) | Value::Set(_) | Value::Regex(_)
    ) {
        return false;
    }
    match (a, b) {
        (Value::Nil, Value::Nil) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Keyword(x), Value::Keyword(y)) => x == y,
        (Value::Atom(x), Value::Atom(y)) => Arc::ptr_eq(x, y),
        (Value::Fn(x), Value::Fn(y)) => Arc::ptr_eq(x, y),
        (Value::Builtin(x), Value::Builtin(y)) => Arc::ptr_eq(x, y),
        (Value::Native(x), Value::Native(y)) => std::ptr::addr_eq(Arc::as_ptr(x), Arc::as_ptr(y)),
        (Value::MapLit(x), Value::MapLit(y)) => Arc::ptr_eq(x, y),
        (Value::SetLit(x), Value::SetLit(y)) => Arc::ptr_eq(x, y),
        _ => false,
    }
}

pub(crate) fn to_float(v: &Value) -> Option<f64> {
    match v {
        Value::Int(i) => Some(*i as f64),
        Value::Float(f) => Some(*f),
        _ => None,
    }
}

/// Go's `seqItems`.
pub fn seq_items(v: &Value) -> Option<Cow<'_, [Value]>> {
    match v {
        Value::Nil => Some(Cow::Borrowed(&[])),
        Value::List(l) => Some(Cow::Borrowed(&l.items)),
        Value::Vector(x) => Some(Cow::Borrowed(x.as_slice())),
        Value::Set(s) => Some(Cow::Borrowed(s.items())),
        Value::Map(m) => Some(Cow::Owned(
            m.iter().map(|(k, v)| Value::vector(vec![k.clone(), v.clone()])).collect(),
        )),
        Value::Str(s) => Some(Cow::Owned(s.chars().map(|c| Value::Str(Arc::from(c.to_string()))).collect())),
        _ => None,
    }
}

/// Go's `compare`.
pub(crate) fn compare(a: &Value, b: &Value) -> std::result::Result<i32, String> {
    if let Some(fa) = to_float(a) {
        let fb = match to_float(b) {
            Some(f) => f,
            None => return Err(format!("cannot compare a number with a {}", type_name(b))),
        };
        return Ok(if fa < fb {
            -1
        } else if fa > fb {
            1
        } else {
            0
        });
    }
    match (a, b) {
        (Value::Nil, _) => return Ok(if b.is_nil() { 0 } else { -1 }),
        (Value::Str(x), Value::Str(y)) => return Ok(ord(x.as_bytes().cmp(y.as_bytes()))),
        (Value::Keyword(x), Value::Keyword(y)) => return Ok(ord(x.0.as_bytes().cmp(y.0.as_bytes()))),
        (Value::Bool(x), Value::Bool(y)) => {
            return Ok(if x == y {
                0
            } else if !x {
                -1
            } else {
                1
            })
        }
        (Value::Vector(x), Value::Vector(y)) => {
            for (xi, yi) in x.iter().zip(y.iter()) {
                let c = compare(xi, yi)?;
                if c != 0 {
                    return Ok(c);
                }
            }
            return Ok(ord(x.len().cmp(&y.len())));
        }
        _ => {}
    }
    if b.is_nil() {
        return Ok(1);
    }
    Err(format!("cannot compare a {} with a {}", type_name(a), type_name(b)))
}

fn ord(o: std::cmp::Ordering) -> i32 {
    match o {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

/// Go's `sortItems`: a stable sort that calls `key` once per item and then
/// either `less` or `compare`, in exactly the order Go's `sort.SliceStable` does.
pub(crate) fn sort_items<E>(
    items: &mut [Value],
    key: Option<&mut dyn FnMut(&Value) -> std::result::Result<Value, E>>,
    less: Option<&mut dyn FnMut(&Value, &Value) -> std::result::Result<bool, E>>,
    cmp_err: impl std::ops::Fn(String) -> E,
) -> std::result::Result<(), E> {
    let keys: Vec<Value> = match key {
        Some(k) => {
            let mut out = Vec::with_capacity(items.len());
            for x in items.iter() {
                out.push(k(x)?);
            }
            out
        }
        None => items.to_vec(),
    };
    let mut idx: Vec<usize> = (0..items.len()).collect();
    let mut err: Option<E> = None;
    {
        let mut less = less;
        let mut lessf = |i: usize, j: usize| -> bool {
            if err.is_some() {
                return false;
            }
            match less.as_mut() {
                Some(l) => match l(&keys[i], &keys[j]) {
                    Ok(b) => b,
                    Err(e) => {
                        err = Some(e);
                        false
                    }
                },
                None => match compare(&keys[i], &keys[j]) {
                    Ok(c) => c < 0,
                    Err(e) => {
                        err = Some(cmp_err(e));
                        false
                    }
                },
            }
        };
        go_stable(&mut idx, &mut lessf);
    }
    if let Some(e) = err {
        return Err(e);
    }
    let out: Vec<Value> = idx.iter().map(|&j| items[j].clone()).collect();
    items.clone_from_slice(&out);
    Ok(())
}

/// A port of Go's `sort.SliceStable` (insertion sort blocks + SymMerge) over
/// an index slice; `less` receives the indices stored at two positions.
fn go_stable(data: &mut [usize], less: &mut dyn FnMut(usize, usize) -> bool) {
    let n = data.len();
    let mut block = 20;
    let (mut a, mut b) = (0, block);
    while b <= n {
        insertion_sort(data, a, b, less);
        a = b;
        b += block;
    }
    insertion_sort(data, a, n, less);
    while block < n {
        a = 0;
        b = 2 * block;
        while b <= n {
            sym_merge(data, a, a + block, b, less);
            a = b;
            b += 2 * block;
        }
        let m = a + block;
        if m < n {
            sym_merge(data, a, m, n, less);
        }
        block *= 2;
    }
}

fn lt(data: &[usize], i: usize, j: usize, less: &mut dyn FnMut(usize, usize) -> bool) -> bool {
    less(data[i], data[j])
}

fn insertion_sort(data: &mut [usize], a: usize, b: usize, less: &mut dyn FnMut(usize, usize) -> bool) {
    for i in a + 1..b {
        let mut j = i;
        while j > a && lt(data, j, j - 1, less) {
            data.swap(j, j - 1);
            j -= 1;
        }
    }
}

fn sym_merge(data: &mut [usize], a: usize, m: usize, b: usize, less: &mut dyn FnMut(usize, usize) -> bool) {
    if m - a == 1 {
        let (mut i, mut j) = (m, b);
        while i < j {
            let h = (i + j) >> 1;
            if lt(data, h, a, less) {
                i = h + 1;
            } else {
                j = h;
            }
        }
        let mut k = a;
        while k + 1 < i {
            data.swap(k, k + 1);
            k += 1;
        }
        return;
    }
    if b - m == 1 {
        let (mut i, mut j) = (a, m);
        while i < j {
            let h = (i + j) >> 1;
            if !lt(data, m, h, less) {
                i = h + 1;
            } else {
                j = h;
            }
        }
        let mut k = m;
        while k > i {
            data.swap(k, k - 1);
            k -= 1;
        }
        return;
    }
    let mid = (a + b) >> 1;
    let n = mid + m;
    let (mut start, mut r) = if m > mid { (n - b, mid) } else { (a, m) };
    let p = n - 1;
    while start < r {
        let c = (start + r) >> 1;
        if !lt(data, p - c, c, less) {
            start = c + 1;
        } else {
            r = c;
        }
    }
    let end = n - start;
    if start < m && m < end {
        rotate(data, start, m, end);
    }
    if a < start && start < mid {
        sym_merge(data, a, start, mid, less);
    }
    if mid < end && end < b {
        sym_merge(data, mid, end, b, less);
    }
}

fn swap_range(data: &mut [usize], a: usize, b: usize, n: usize) {
    for i in 0..n {
        data.swap(a + i, b + i);
    }
}

fn rotate(data: &mut [usize], a: usize, m: usize, b: usize) {
    let mut i = m - a;
    let mut j = b - m;
    while i != j {
        if i > j {
            swap_range(data, m - i, m, j);
            i -= j;
        } else {
            swap_range(data, m - i, m + j - i, i);
            j -= i;
        }
    }
    swap_range(data, m - i, m, i);
}
