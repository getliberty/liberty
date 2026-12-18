//! `error-swallow`: errors are never silent. Judged on the AST
//! of the non-test Rust of `crates/*/src` and `xtask/src` (items under
//! `#[cfg(test)]`, `tests.rs` and `tests/` skipped), so neither layout,
//! comments nor string literals change the verdict:
//! - a match arm whose pattern binds nothing from the error (`Err(_)`,
//!   `Err(_e)`, `Err(..)`, `Err(Wrapper(_))`, `Err(Type { .. })`; see
//!   [`catch_all`]) or a `_` arm of a match with an `Ok(…)` arm, whose body
//!   neither propagates nor reports (see [`reports`]); a guard does not
//!   exempt it;
//! - `.ok();` as a statement, `let _ = <call>`, `let _: T = <call>`,
//!   `let _name = <call>` (unless it ends in `?`), `_ = …`, and
//!   `drop(<call>)`/`forget(<call>)` as a statement;
//! - a name bound to an error (`Err(e)` arm, `if let Err(e)`, an error
//!   handler's `|e|`) given to `drop`/`forget` or bound to `let _…`, and any
//!   local discarded by `let _… = r` (also through `(r)` or `{ r }`);
//! - an `if let Err(…)` whose body does nothing (`{}`, `{ () }`, `{ ; }`);
//! - an error handler that ignores the error: `unwrap_or_else(|_…|`,
//!   `map_or_else(|_…|`, `or_else(|_…|`, `map_err(|_name| …)`,
//!   `map_err(|_| ())`, or `drop` as the handler;
//! - a `Result` (parse, read, env, conversion, or `.ok()`) defaulted with
//!   `unwrap_or(…)`, `unwrap_or_default()` or `map_or(…)`, also through
//!   `and_then`/`map`/`filter` and through a local the `Result` was bound to.
//!
//! Macro bodies are parsed as code where they are code ([`macros`]).
//!
//! A statement may opt out with `// error-ok: <reason>` on one of its lines or
//! in the comment lines directly above it; the reason is required. Every
//! opt-out is itself an `error-ok` finding, counted per file in
//! `.config/tidy-baseline.toml`, and that baseline may only shrink: tidy
//! rejects any entry `main` does not have. A new opt-out therefore cannot land
//! without the owner reviewing and accepting the baseline growth; fix the code
//! instead wherever possible. JavaScript glue is checked by [`super::js_catch`].
//! - `calls`: method and function calls that drop an error.
//! - `catch_all`: patterns that bind nothing from an error, judged on the AST.
//! - `exprs`: what a `let` binds, what its value is and where an expression starts.
//! - `macros`: code inside macro calls.
//! - `reports`: whether a match arm body propagates or reports its error, read from the body's
//!   tokens (so macro arguments count, and comments and string literals never do).
//! - `statements`: the checks on a whole statement, and the locals a `let` leaves holding a
//!   `Result`.
//! - `swallow`: the `error-swallow` rule over Rust: every `Problem` of every product and tooling
//!   file becomes a finding, or a counted `error-ok` opt-out.
//! - `visitor`: the AST walk of one file for swallowed errors.

mod calls;
mod catch_all;
mod exprs;
mod macros;
mod reports;
mod statements;
mod swallow;
#[cfg(test)]
mod tests;
mod visitor;

pub(crate) use swallow::ErrorSwallow;
