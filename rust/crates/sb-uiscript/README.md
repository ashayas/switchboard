# sb-uiscript

Rust port of Switchboard's `uiscript/` package: declarative UI interface schema, strict JSON parser and validator, and synchronous data-binding / condition evaluator.

## Architecture

- **`schema.rs`**: Go-compatible data types (`Interface`, `Node`, `Action`, `Column`, `Kind`, `Field`, `PropKind`), schema tables (`SLOTS`, `SESSION_SLOTS`, `CONTAINERS`, `TEXT_TYPES`, `NATIVE_TYPES`, `COMPONENTS`, `COMPONENT_NEEDS_SESSION`, `COMMON_PROPS`, `SIZE_PROPS`, `TYPE_PROPS`, `ACTIONS`, `ROOT_FIELD`, `SESSION_FIELD`), and limits (`MAX_BYTES = 64 KiB`, `MAX_INTERFACES = 20`, `DEFAULT_NAME = "Default"`).
- **`wire.rs`**: Custom Go-exact JSON decoder matching Go's `encoding/json` semantics (`DisallowUnknownFields` during strict `parse`/`parse_node`, case-insensitive field matching, lenient serde deserialization when loading stored state).
- **`validate.rs`**: Entry points `parse`, `parse_node`, `check_name`, `columns`, and `Interface::check`, reporting all validation errors with Go-identical dot/index paths (e.g., `slots.board.kids[0].props.gap: ...`).
- **`binding.rs`**: Synchronous `Scope` evaluation (`new_scope`, `Scope::lookup`, `Scope::interp`, `Scope::value`, `Scope::action`, `Scope::cond`, `Scope::expand`, `items`, `number`) supporting `{{path}}` interpolation, typed single-binding resolution, `each`/`as` iteration, and `if` boolean/comparison expressions (`&&`, `||`, `!`, `==`, `!=`, `<`, `<=`, `>`, `>=`).

## Conventions & Compatibility

- **Edition 2021, synchronous API**: No async in public APIs.
- **Byte-compatible JSON**: Uses exact Go JSON field names (`onClick`, `as`, `if`, `kids`, `props`, `slots`, `omitempty` via `skip_serializing_if`) and ignores unknown fields on plain serde deserialization while rejecting unknown fields in strict `parse`/`parse_node`.
- **Parity tests**: Ports all 10 test functions and full refusal/acceptance/binding/condition tables from `uiscript/uiscript_test.go`.
