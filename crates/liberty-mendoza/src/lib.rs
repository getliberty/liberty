//! Mendoza patch encoding, decoding and application.
//!
//! Mendoza is the compact JSON differ used by Sanity for the `effects` of
//! listen events and in history. A patch is a small program: applied to the
//! left document it reconstructs the right one. This crate ports the Go
//! reference (`github.com/sanity-io/mendoza`, MIT) and follows the decoder
//! semantics of `mendoza-js` (MIT), which is what Studio runs.
//!
//! # API
//!
//! Documents are `liberty_value::Value`s, the structurally shared
//! document value every Liberty crate uses.
//!
//! - [`create_patch`] / [`create_double_patch`] build patches; documents
//!   nested deeper than [`MAX_DEPTH`] are refused with an [`Error`].
//!   Subtrees both documents share (`Value::ptr_eq`) are copied without
//!   being hashed, so diffing a document against its edited version costs
//!   about the edit.
//! - [`apply_patch`] runs a patch on a borrowed document. The result shares
//!   every subtree the patch does not rebuild with the left document, as
//!   mendoza-js does: cost follows the patch, not the document.
//! - [`Patch`] (de)serializes to and from the flat JSON array wire format,
//!   e.g. `[19, 0, 10, 0, 14, "name"]` ([`Patch::from_value`],
//!   [`Patch::to_value`], serde); [`Op`] are its 24 operations.
//!   [`Patch::from_json`] and [`Patch::to_json`] adapt `serde_json` values
//!   for callers that have not moved to `Value` yet.
//!
//! # Invariants
//!
//! - No I/O and no async: pure functions over `Value`.
//! - `apply_patch(left, &create_patch(left, right)) == Ok(right)` for every
//!   pair of JSON documents (property-tested, including Sanity-like
//!   documents with keyed arrays and Portable Text, and edited versions
//!   sharing subtrees with the original).
//! - Decoding or applying any input returns an [`Error`], never panics.
//! - `apply_patch` never builds a document nested deeper than
//!   [`MAX_DEPTH`] (given a left document within it).
//! - Every `create_patch` runs under the work budget. Only the `testing`
//!   feature (this crate's own tests and benches) can set or lift it.
//! - Object keys are indexed in UTF-16 code-unit order, as mendoza-js sorts
//!   them, in both the encoder and the decoder. The Go reference uses UTF-8
//!   byte order; the two differ only for objects mixing keys in
//!   U+E000..=U+FFFF with keys above U+FFFF, where Go patches are not
//!   mendoza-js compatible and ours are.
//!
//! # Deviations from upstream
//!
//! - Decoder: follows mendoza-js where Go differs (a blank output written
//!   with an empty slice is `""` or `[]`, not `null`). Stricter than both:
//!   errors instead of producing `undefined` values or `"undefined"` keys
//!   (mendoza-js), `""` keys (Go), split UTF-8 characters, results nested
//!   deeper than [`MAX_DEPTH`], or Go panics on empty stacks. One patch from
//!   the mendoza-js test suite is therefore rejected on purpose: it runs
//!   `ArrayAppendSlice` on a string input, which mendoza-js turns into an
//!   array of characters.
//! - Encoder: subtree digests are SHA-256 like Go, but object keys are
//!   length-prefixed; numbers are hashed as doubles, as JavaScript reads
//!   them. Candidate lookups are scoped by parent, and "differs in one
//!   field" lookups in a bucket of more than 32 objects consider only the 8
//!   nearest on each side, so a patch may be larger than Go's on such
//!   arrays. Go's search is unbounded (super-linear on some shapes, such as
//!   nested unkeyed arrays); ours runs under a work budget of
//!   [`WORK_PER_VALUE`] units per value of both documents and, once it is
//!   spent, writes the remaining values out: the patch stays valid but is
//!   larger than Go's. `tests/it/scaling.rs` checks the counted work on the
//!   shapes that blew up. Field deletions are emitted in key order (Go:
//!   random map order). Shared subtrees are only ever copied from their own
//!   partner, so documents that share storage can get a different patch
//!   than the same documents parsed apart.
//!
//! The contract is that every patch is valid (applies left → right in
//! mendoza-js and Go) and minimal-ish, not that it equals Go's bytes; the
//! mendoza-js cross-check (`tests/fixtures/crosscheck/`) checks it on
//! parsed and on storage-sharing pairs.
//!
//! # Testing
//!
//! `cargo nextest run -p liberty-mendoza` (which enables the `testing`
//! feature through a self dev-dependency) runs conformance tests over
//! fixtures from both upstream test suites (`tests/fixtures/README.md` has
//! provenance and licenses), the wire format, decoder semantics, property
//! tests, scaling tests (counted work) and the allocation budget
//! (`benches/mendoza/budget.rs`). `cargo bench -p liberty-mendoza` runs the
//! benchmarks; `tests/fixtures/crosscheck/` holds the mendoza-js cross-check
//! and the Go/JS benchmark harnesses.

#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

mod apply;
mod diff;
mod error;
mod op;
mod patch;
mod wire;

pub use apply::apply_patch;
#[cfg(feature = "testing")]
#[doc(hidden)]
pub use diff::{DiffOptions, DiffStats, create_patch_with_stats};
pub use diff::{WORK_PER_VALUE, create_double_patch, create_patch};
pub use error::Error;
/// Deepest nesting documents may have: one home, `liberty_value`.
pub use liberty_value::MAX_DEPTH;
pub use op::{Op, OpKind};
pub use patch::Patch;
