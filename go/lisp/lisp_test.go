package lisp

import (
	"strings"
	"testing"
	"time"
)

func run(t *testing.T, src string) any {
	t.Helper()
	in := New()
	in.MaxSteps = 1_000_000
	v, err := in.EvalString("t.clj", src)
	if err != nil {
		t.Fatalf("%s: %v", src, err)
	}
	return v
}

func fails(t *testing.T, src string) *Error {
	t.Helper()
	in := New()
	in.MaxSteps = 100_000
	_, err := in.EvalString("t.clj", src)
	if err == nil {
		t.Fatalf("%s: no error", src)
	}
	le, ok := err.(*Error)
	if !ok {
		t.Fatalf("%s: %T %v", src, err, err)
	}
	return le
}

func TestEval(t *testing.T) {
	cases := map[string]string{
		`(+ 1 2 3)`:              `6`,
		`(/ 6 3)`:                `2`,
		`(/ 1 4)`:                `0.25`,
		`(- 5)`:                  `-5`,
		`(mod -7 3)`:             `2`,
		`(str "a" :b 1 nil 2.5)`: `"a:b12.5"`,
		`(let [{:keys [a b] :or {b 9}} {:a 1}] [a b])`:                                      `[1 9]`,
		`(let [[x & more] [1 2 3]] [x more])`:                                               `[1 (2 3)]`,
		`((fn [{s :session}] (:id s)) {:session {:id "x"}})`:                                `"x"`,
		`(loop [i 0 acc []] (if (< i 3) (recur (inc i) (conj acc i)) acc))`:                 `[0 1 2]`,
		`(defn f [n] (if (zero? n) :done (recur (dec n)))) (f 1000)`:                        `:done`,
		`(map #(* % %2) [1 2] [3 4])`:                                                       `(3 8)`,
		`(-> {:a 1} (assoc :b 2) (update :a inc))`:                                          `{:a 2, :b 2}`,
		`(->> [3 1 2] (sort) (map inc) (into []))`:                                          `[2 3 4]`,
		`(cond-> {} true (assoc :x 1) false (assoc :y 2))`:                                  `{:x 1}`,
		`(for [x [1 2 3] :when (odd? x)] (* 10 x))`:                                         `[10 30]`,
		`(case :b :a 1 (:b :c) 2 3)`:                                                        `2`,
		`(re-find #"(?i)review" "Code REVIEW")`:                                             `"REVIEW"`,
		`(re-find #"([A-Z]+)-(\d+)" "fix ABC-12 now")`:                                      `["ABC-12" "ABC" "12"]`,
		`(str/join ", " (map name [:a :b]))`:                                                `"a, b"`,
		`(get-in {:a {:b [1 2]}} [:a :b 1])`:                                                `2`,
		`(group-by :host [{:host "a"} {:host "b"} {:host "a"}])`:                            `{"a" [{:host "a"} {:host "a"}], "b" [{:host "b"}]}`,
		`(try (throw (ex-info "bad" {:n 1})) (catch Exception e [(:message e) (:data e)]))`: `["bad" {:n 1}]`,
		`(let [a (atom 0)] (dotimes [_ 3] (swap! a + 2)) @a)`:                               `6`,
		`(when-let [x (first [])] x)`:                                                       `nil`,
		`(= [1 2] '(1 2))`:                                                                  `true`,
		`(#{:a :b} :a)`:                                                                     `:a`,
		`(defn g ([] (g 1)) ([x] (* 2 x))) (g)`:                                             `2`,
		`(let [s (atom #{1 2})] (swap! s disj 1) @s)`:                                       `#{2}`,
	}
	for src, want := range cases {
		if got := Pr(run(t, src)); got != want {
			t.Errorf("%s = %s, want %s", src, got, want)
		}
	}
}

func TestReadErrors(t *testing.T) {
	for src, want := range map[string]string{
		"(+ 1\n  (foo":   "t.clj:2:3: this form is not closed",
		`"abc`:           "t.clj:1:1: this string is not closed",
		"(let [x 1] x))": "t.clj:1:14: unexpected )",
		"{:a}":           "t.clj:1:1: a map literal needs an even number",
		`#"(unclosed"`:   "t.clj:1:1: bad regex",
	} {
		_, err := Read("t.clj", src)
		if err == nil || !strings.HasPrefix(err.Error(), want) {
			t.Errorf("%q: %v, want %s", src, err, want)
		}
	}
}

func TestErrorPositions(t *testing.T) {
	e := fails(t, "(defn f [x]\n  (+ x :a))\n(f 1)")
	if e.Pos.Line != 2 || e.Pos.Col != 3 || !strings.Contains(e.Msg, "+ needs numbers") {
		t.Fatalf("%v", e)
	}
	if len(e.Trace) == 0 || e.Trace[0].Line != 3 {
		t.Fatalf("trace %v", e.Trace)
	}
	if e := fails(t, "\n  (nope 1)"); e.Pos.Line != 2 || !strings.Contains(e.Msg, "unable to resolve symbol nope") {
		t.Fatalf("%v", e)
	}
	if e := fails(t, "(defn h [x] (inc (recur x))) (h 1)"); !strings.Contains(e.Msg, "tail position") {
		t.Fatalf("%v", e)
	}
	if e := fails(t, `(def str 1)`); !strings.Contains(e.Msg, "cannot redefine str") {
		t.Fatalf("%v", e)
	}
	if e := fails(t, `(def sb/x 1)`); !strings.Contains(e.Msg, "belong to Switchboard") {
		t.Fatalf("%v", e)
	}
}

func TestBudgets(t *testing.T) {
	in := New()
	in.MaxSteps = 10_000
	_, err := in.EvalString("t.clj", "(loop [] (recur))")
	if err == nil || !strings.Contains(err.Error(), "stopped after 10000 steps") {
		t.Fatalf("steps: %v", err)
	}
	if _, err := in.EvalString("t.clj", "(try (loop [] (recur)) (catch e e :caught))"); err == nil {
		t.Fatal("try caught a budget stop")
	}
	in = New()
	in.MaxTime = 20 * time.Millisecond
	start := time.Now()
	if _, err := in.EvalString("t.clj", "(loop [] (recur))"); err == nil || !strings.Contains(err.Error(), "longer than") {
		t.Fatalf("time: %v", err)
	}
	if time.Since(start) > time.Second {
		t.Fatal("the time limit did not stop it")
	}
	in = New()
	in.MaxSteps = 10_000_000
	if _, err := in.EvalString("t.clj", "(range 1000000)"); err == nil || !strings.Contains(err.Error(), "grew past") {
		t.Fatalf("size: %v", err)
	}
	if _, err := in.EvalString("t.clj", `(reduce (fn [s _] (str s s)) "x" (range 40))`); err == nil || !strings.Contains(err.Error(), "grew past") {
		t.Fatalf("string: %v", err)
	}
	if _, err := in.EvalString("t.clj", "(defn d [n] (d (inc n))) (d 0)"); err == nil || !strings.Contains(err.Error(), "nested deeper") {
		t.Fatalf("depth: %v", err)
	}
}

func TestHostCalls(t *testing.T) {
	in := New()
	var seen []Pos
	in.DefFn("sb/here", func(in *Interp, a []any) (any, error) {
		seen = append(seen, in.CallPos())
		return nil, nil
	})
	if err := in.Load("init.clj", "\n\n  (sb/here)"); err != nil {
		t.Fatal(err)
	}
	if len(seen) != 1 || seen[0].Line != 3 || seen[0].Col != 3 {
		t.Fatalf("%v", seen)
	}
	if err := in.Load("init.clj", `(defn add [a b] (+ a b))`); err != nil {
		t.Fatal(err)
	}
	f, _ := in.Global("add")
	v, err := in.Apply(f, int64(2), int64(3))
	if err != nil || v != int64(5) {
		t.Fatalf("%v %v", v, err)
	}
}
