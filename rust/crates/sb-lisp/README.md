# sb-lisp

Rust port of Switchboard's embedded Clojure-like Lisp (`lisp/`).

## Architecture

- **`value.rs`**: Runtime values (`Value`), source positions (`Pos`), `Keyword`, `Symbol`, `List`, `Vector`, insertion-ordered `Map` and `Set`, `Regex`, thread-safe `Atom` (`parking_lot::Mutex`), user functions (`Fn`), host builtins (`Builtin`), and opaque host handles (`Native`), plus Go-compatible `equal`, `truthy`, `type_name`, and `seq_items`.
- **`read.rs`**: Clojure-subset reader (`read`, `read_data`) with `Pos` line/column tracking, strings/escapes, keywords, symbols, lists, vectors, maps, sets, regex literals `#""`, quote/syntax-quote/unquote/unquote-splicing, anonymous functions `#(...)`, deref `@`, comments, and `#_` discard.
- **`print.rs`**: `str_val` (human `str`), `pr` (readable `pr-str`), and `go_quote` matching Go `strconv.Quote`.
- **`eval.rs`**: Tree-walking evaluator (`Interp`, `State`, `special_forms`) with lexical scopes, closures, multi-arity & variadic functions, sequential/associative destructuring (`:keys`, `:or`, `:as`, `&`), tail-call `loop`/`recur`, macros, `try`/`catch`/`throw`, step/time/depth/size budgets (`BudgetError`, `MAX_ITEMS`, `MAX_STRING`), `charge`, and `suspend`/`resume` for parked host calls.
- **`core.rs` & `gore.rs`**: Full standard library builtins matching `lisp/core.go`, including `str/*` helpers, higher-order sequence operations, maps/sets/vectors, atoms, exception maps, and Go-compatible regex helpers.
- **`error.rs`**: `LispError` (position + call trace), `BudgetError`, and unified `Error`/`Result`.

## Conventions & Compatibility

- **Edition 2021, synchronous API**: No async in public APIs; `Value` is `Send + Sync`.
- **Parity tests**: Ports all 5 test suites (`eval`, `read_errors`, `error_positions`, `budgets`, `host_calls`) from `lisp/lisp_test.go` plus `read_data`/`suspend`/`resume` checks.
