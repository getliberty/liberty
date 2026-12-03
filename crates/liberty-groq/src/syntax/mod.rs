//! GROQ syntax: spans, tokens, the lexer, the surface AST and the parser.
//!
//! The grammar, binding powers and parse-time checks are a port of groq-js
//! (`rawParser.js`, `parser.ts`) and the GROQ spec.
//!
//! # Deviations from groq-js
//!
//! Stricter, following the spec:
//! - Unknown escapes (`"\\q"`) and lone UTF-16 surrogates (`"\\uD83D"`) are
//!   syntax errors (spec §4 "String"); groq-js decodes them to `undefined` or
//!   a lone surrogate.
//! - A custom function takes exactly one `$parameter` (spec §12
//!   `FuncParams : ( Param )`); groq-js rejects others later, at validation.
//! - `| name` not directly followed by `(` or `::` is an error; groq-js
//!   silently drops the identifier.
//!
//! More lenient:
//! - A `//` comment may end the query without a trailing newline (spec §2
//!   "Comments"); groq-js needs the newline.
//! - `fn` starts a declaration only when an identifier follows it, so
//!   `fname == 1` parses; groq-js treats any query starting with `fn` as a
//!   declaration.
//!
//! Resource limits (no groq-js equivalent): parser recursion is capped at
//! 128 levels and tree height at 2048, so hostile input cannot overflow the
//! stack while parsing, dropping or walking the tree. Exceeding either is
//! [`error::ErrorKind::TooDeep`].
//!
//! Checks deferred to name resolution (M1b), which groq-js does while
//! building its AST:
//! - `cond => value` is accepted in any function call's arguments; only
//!   `select()` allows it.
//! - `e asc` / `e desc` is accepted in any pipe call's arguments; only
//!   `order()` allows it.
//! - `.( … )` nested selectors and `(a, b)` tuples parse anywhere; they are
//!   only meaningful as `diff::` selectors.
//!
//! Ported as-is, including quirks: in `x in (a)` the parentheses belong to
//! the `in` syntax, not a group, so `x in (a)[0]` applies `[0]` to the whole
//! `in` expression, exactly like groq-js.

pub(crate) mod ast;
mod error;
mod lexer;
mod parser;
mod span;
mod string;
#[cfg(test)]
pub(crate) mod testing;
mod token;

pub(crate) use parser::parse_in;
pub(crate) use span::Span;
pub use string::write_string_literal;
pub use token::is_plain_identifier;
