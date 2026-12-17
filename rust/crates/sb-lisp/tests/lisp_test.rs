//! Ports of `lisp/lisp_test.go`, one Rust test per Go test.

use std::time::{Duration, Instant};

use parking_lot::Mutex;
use sb_lisp::{pr, read, Error, Interp, LispError, Pos, Value};
use std::sync::Arc;

fn run(src: &str) -> Value {
    let mut i = Interp::new();
    i.max_steps = 1_000_000;
    match i.eval_string("t.clj", src) {
        Ok(v) => v,
        Err(e) => panic!("{src}: {e}"),
    }
}

fn fails(src: &str) -> LispError {
    let mut i = Interp::new();
    i.max_steps = 100_000;
    match i.eval_string("t.clj", src) {
        Ok(_) => panic!("{src}: no error"),
        Err(Error::Lisp(le)) => le,
        Err(e) => panic!("{src}: {e:?} {e}"),
    }
}

#[test]
fn eval() {
    let cases: &[(&str, &str)] = &[
        (r#"(+ 1 2 3)"#, r#"6"#),
        (r#"(/ 6 3)"#, r#"2"#),
        (r#"(/ 1 4)"#, r#"0.25"#),
        (r#"(- 5)"#, r#"-5"#),
        (r#"(mod -7 3)"#, r#"2"#),
        (r#"(str "a" :b 1 nil 2.5)"#, r#""a:b12.5""#),
        (r#"(let [{:keys [a b] :or {b 9}} {:a 1}] [a b])"#, r#"[1 9]"#),
        (r#"(let [[x & more] [1 2 3]] [x more])"#, r#"[1 (2 3)]"#),
        (r#"((fn [{s :session}] (:id s)) {:session {:id "x"}})"#, r#""x""#),
        (r#"(loop [i 0 acc []] (if (< i 3) (recur (inc i) (conj acc i)) acc))"#, r#"[0 1 2]"#),
        (r#"(defn f [n] (if (zero? n) :done (recur (dec n)))) (f 1000)"#, r#":done"#),
        (r#"(map #(* % %2) [1 2] [3 4])"#, r#"(3 8)"#),
        (r#"(-> {:a 1} (assoc :b 2) (update :a inc))"#, r#"{:a 2, :b 2}"#),
        (r#"(->> [3 1 2] (sort) (map inc) (into []))"#, r#"[2 3 4]"#),
        (r#"(cond-> {} true (assoc :x 1) false (assoc :y 2))"#, r#"{:x 1}"#),
        (r#"(for [x [1 2 3] :when (odd? x)] (* 10 x))"#, r#"[10 30]"#),
        (r#"(case :b :a 1 (:b :c) 2 3)"#, r#"2"#),
        (r#"(re-find #"(?i)review" "Code REVIEW")"#, r#""REVIEW""#),
        (r#"(re-find #"([A-Z]+)-(\d+)" "fix ABC-12 now")"#, r#"["ABC-12" "ABC" "12"]"#),
        (r#"(str/join ", " (map name [:a :b]))"#, r#""a, b""#),
        (r#"(get-in {:a {:b [1 2]}} [:a :b 1])"#, r#"2"#),
        (
            r#"(group-by :host [{:host "a"} {:host "b"} {:host "a"}])"#,
            r#"{"a" [{:host "a"} {:host "a"}], "b" [{:host "b"}]}"#,
        ),
        (r#"(try (throw (ex-info "bad" {:n 1})) (catch Exception e [(:message e) (:data e)]))"#, r#"["bad" {:n 1}]"#),
        (r#"(let [a (atom 0)] (dotimes [_ 3] (swap! a + 2)) @a)"#, r#"6"#),
        (r#"(when-let [x (first [])] x)"#, r#"nil"#),
        (r#"(= [1 2] '(1 2))"#, r#"true"#),
        (r#"(#{:a :b} :a)"#, r#":a"#),
        (r#"(defn g ([] (g 1)) ([x] (* 2 x))) (g)"#, r#"2"#),
        (r#"(let [s (atom #{1 2})] (swap! s disj 1) @s)"#, r#"#{2}"#),
    ];
    let mut bad = Vec::new();
    for (src, want) in cases {
        let got = pr(&run(src));
        if got != *want {
            bad.push(format!("{src} = {got}, want {want}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn read_errors() {
    let cases: &[(&str, &str)] = &[
        ("(+ 1\n  (foo", "t.clj:2:3: this form is not closed"),
        (r#""abc"#, "t.clj:1:1: this string is not closed"),
        ("(let [x 1] x))", "t.clj:1:14: unexpected )"),
        ("{:a}", "t.clj:1:1: a map literal needs an even number"),
        (r#"#"(unclosed""#, "t.clj:1:1: bad regex"),
    ];
    for (src, want) in cases {
        match read("t.clj", src) {
            Ok(_) => panic!("{src:?}: no error, want {want}"),
            Err(e) => assert!(e.to_string().starts_with(want), "{src:?}: {e}, want {want}"),
        }
    }
}

#[test]
fn error_positions() {
    let e = fails("(defn f [x]\n  (+ x :a))\n(f 1)");
    assert!(e.pos.line == 2 && e.pos.col == 3 && e.msg.contains("+ needs numbers"), "{e}");
    assert!(!e.trace.is_empty() && e.trace[0].line == 3, "trace {:?}", e.trace);
    let e = fails("\n  (nope 1)");
    assert!(e.pos.line == 2 && e.msg.contains("unable to resolve symbol nope"), "{e}");
    let e = fails("(defn h [x] (inc (recur x))) (h 1)");
    assert!(e.msg.contains("tail position"), "{e}");
    let e = fails("(def str 1)");
    assert!(e.msg.contains("cannot redefine str"), "{e}");
    let e = fails("(def sb/x 1)");
    assert!(e.msg.contains("belong to Switchboard"), "{e}");
}

#[test]
fn budgets() {
    let mut i = Interp::new();
    i.max_steps = 10_000;
    let err = i.eval_string("t.clj", "(loop [] (recur))").expect_err("steps: no error");
    assert!(err.to_string().contains("stopped after 10000 steps"), "steps: {err}");
    assert!(
        i.eval_string("t.clj", "(try (loop [] (recur)) (catch e e :caught))").is_err(),
        "try caught a budget stop"
    );

    let mut i = Interp::new();
    i.max_time = Duration::from_millis(20);
    let start = Instant::now();
    let err = i.eval_string("t.clj", "(loop [] (recur))").expect_err("time: no error");
    assert!(err.to_string().contains("longer than"), "time: {err}");
    assert!(start.elapsed() <= Duration::from_secs(1), "the time limit did not stop it");

    let mut i = Interp::new();
    i.max_steps = 10_000_000;
    let err = i.eval_string("t.clj", "(range 1000000)").expect_err("size: no error");
    assert!(err.to_string().contains("grew past"), "size: {err}");
    let err =
        i.eval_string("t.clj", r#"(reduce (fn [s _] (str s s)) "x" (range 40))"#).expect_err("string: no error");
    assert!(err.to_string().contains("grew past"), "string: {err}");
    let err = i.eval_string("t.clj", "(defn d [n] (d (inc n))) (d 0)").expect_err("depth: no error");
    assert!(err.to_string().contains("nested deeper"), "depth: {err}");
}

#[test]
fn host_calls() {
    let mut i = Interp::new();
    let seen: Arc<Mutex<Vec<Pos>>> = Arc::default();
    let s = seen.clone();
    i.def_fn("sb/here", move |i, _| {
        s.lock().push(i.call_pos());
        Ok(Value::Nil)
    });
    i.load("init.clj", "\n\n  (sb/here)").unwrap();
    {
        let seen = seen.lock();
        assert!(seen.len() == 1 && seen[0].line == 3 && seen[0].col == 3, "{seen:?}");
    }
    i.load("init.clj", "(defn add [a b] (+ a b))").unwrap();
    let f = i.global("add").unwrap();
    let v = i.apply(&f, vec![Value::Int(2), Value::Int(3)]).unwrap();
    assert!(matches!(v, Value::Int(5)), "{v}");
}

#[test]
fn read_data_and_suspend_resume() {
    let v = sb_lisp::read_data(r#"{:a [1 2] :b #{:x :y}}"#).unwrap();
    assert_eq!(pr(&v), r#"{:a [1 2], :b #{:x :y}}"#);
    assert!(sb_lisp::read_data("").is_err());
    assert!(sb_lisp::read_data("1 2").is_err());

    let mut i = Interp::new();
    i.set_budget(50_000, Duration::from_secs(1));
    let st = i.suspend();
    i.resume(st);
    assert!(sb_lisp::special_forms().contains(&"recur".to_string()));
    assert!(i.names().iter().any(|n| n == "map"));
}
