# liberty-groq

## Purpose

GROQ lexer, parser, AST, evaluator, functions, and the planner that produces a backend-neutral plan.

## Public API

- `parse(query) -> Result<Query, Error>`: lexes and parses the full GROQ grammar into a spanned surface AST; syntax errors are `Error::Parse { message, span }` with a byte range.
- `evaluate(..)`: not implemented yet (`Error::NotImplemented`).

## Invariants

- No I/O and no async or I/O dependencies; compiles to WASM.
- Depends only on `liberty-core`.
- The in-memory evaluator is the single definition of GROQ semantics; it is what the groq-test-suite certifies.
- SQL is only an accelerator: a planned query and the pure evaluator must return identical results.

## How to test

```sh
cargo nextest run -p liberty-groq
```

The suite gates (`tests/it/suite_parse.rs`, `tests/it/suite_sharing.rs`) read the pinned checkout from `$LIBERTY_GROQ_SUITE` and `$LIBERTY_GROQ_SUITE_DATASETS`, which `cargo xtask verify` sets, and fail when either is missing. Without them they skip with a note; run `cargo xtask verify --stage unit` (`tests/it/suite_load.rs`).
