//! The JSON document value that groq, mendoza, mutate, store, listen and api
//! share: parsed once, cloned in O(1), edited by path copying.
//!
//! # Architecture
//! [`Value`] is `Null | Bool | Number(f64) | String(Str) | Array | Object`.
//! Strings and keys ([`Str`]) are inline up to 23 bytes and shared beyond.
//! An [`Object`] keeps insertion order in one shared allocation; objects with
//! more than 32 keys build a hash index on first lookup. An [`Array`] is a
//! rope: one flat shared slice, or a few views into shared chunks, so
//! appending a slice of another array ([`ArrayBuilder::append_slice`]) costs
//! one view instead of one clone per element. Every edit copies only the
//! containers on its path (`Arc::make_mut`); untouched subtrees stay shared
//! with every other version, and [`Value::ptr_eq`] / [`Value::same_as`] use
//! that to skip them.
//!
//! JSON comes in through serde straight into the type ([`Value::from_slice`],
//! `str::parse`) and goes out exactly as JavaScript's `JSON.stringify` writes
//! it ([`Value::write_json`], [`JsFormatter`] for serde DTOs).
//!
//! This crate is also the one home of the facts about the document shape
//! that every crate shares: the nesting limit [`MAX_DEPTH`], JavaScript's
//! safe-integer range ([`MAX_SAFE_INTEGER`], [`safe_integer`]) and number
//! text ([`NumberText`]). Operational budgets live in
//! `liberty_core::Limits` instead; this crate depends on nothing.
//!
//! ## Invariants
//! - **Architecture Invariant:** no I/O, no clocks; a leaf crate with no
//!   Liberty dependencies. (checked: tidy `io-free`, allowed-deps)
//! - **Architecture Invariant:** an object never holds a key twice; parsing
//!   and building keep the last value in the first key's place, as
//!   `JSON.parse` does; [`UniqueEntries`] applies the same rule to entries
//!   of any value type. (checked: `tests/it/parse_limits.rs`)
//! - **Architecture Invariant:** parsed values nest at most [`MAX_DEPTH`]
//!   levels, which bounds every recursive walk and drop. (checked:
//!   `tests/it/parse_limits.rs`) Only parsing (and the `serde_json`
//!   conversion) enforces it: values built through the API (`insert`,
//!   `push`, builders) are not checked, because tracking depth would cost
//!   every edit. Callers that place values from requests (mutate, mendoza)
//!   bound depth where they place them.
//! - **Architecture Invariant:** an edit never changes a value another clone
//!   can see. (checked: `tests/it/rope_properties.rs`, `tests/it/edit.rs`)
//! - **Architecture Invariant:** `write_json` output is byte-identical to
//!   `JSON.stringify` for every value. (checked: `tests/it/numbers.rs`,
//!   `tests/it/roundtrip_properties.rs`)
//!
//! ## API boundary
//! Public: [`Value`], [`Str`], [`Object`], [`ObjectBuilder`],
//! [`UniqueEntries`], [`KeysUtf16Order`], [`Array`], [`ArrayBuilder`], [`ArrayIter`],
//! [`JsFormatter`], [`NumberText`], [`Report`], [`Error`], [`NulCharacter`], [`json_nul_at`], [`MAX_DEPTH`],
//! [`MAX_SAFE_INTEGER`], [`safe_integer`]; with the
//! `serde_json_convert` feature (off by default; crates still migrating
//! enable it), conversions from and to `serde_json::Value`.
//! Consumers (migration plan): mendoza, mutate, store, listen, api, groq.
//! Changing a public item is an architecture change.
//!
//! ## Testing
//! Narrowest loop: `cargo nextest run -p liberty-value -E 'test(<name>)'`.
//! Scaling (counted work, not time): `tests/it/scaling.rs`. Memory budget
//! (allocations, retained bytes): `benches/value/budget.rs`. Bench:
//! `cargo bench -p liberty-value --bench value`.

#![warn(missing_docs)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

mod array;
mod compare;
mod error;
mod json;
mod number;
mod object;
mod report;
mod string;
mod value;

pub use array::{Array, ArrayBuilder, ArrayIter};
pub use error::{Error, NulCharacter};
pub use json::{JsFormatter, MAX_DEPTH, json_nul_at, write_json_string};
pub use number::{MAX_SAFE_INTEGER, NumberText, safe_integer};
pub use object::{KeysUtf16Order, Object, ObjectBuilder, UniqueEntries};
pub use report::Report;
pub use string::{Str, bytes_sort_like_utf16, compare_utf16};
pub use value::Value;
