//! Traversal kinds: attribute and element access, slices, filters, array
//! coercion, `Map`, `FlatMap` and projections (groq-js 03efc92
//! `evaluate.ts:327-450, 730-765`). Owned by M1b Task 1.
//!
//! **Scopes.** groq-js evaluates `Map`/`FlatMap` bodies in a *hidden* scope
//! (`scope.ts` `createHidden`): `@` is the element, but a scope nested in it
//! (a filter predicate, a projection) gets the hidden scope's *parent* as
//! `^`, so `^` never names an intermediate traversal value. Here a body is
//! evaluated with its element passed as `this` beside the enclosing,
//! visible `scope`: a `This` at the root of a traversal chain reads `this`,
//! and nested scopes are built from `scope`. Bodies are chains rooted at
//! `This` (`lower::traversal`), so no other node ever sees `this`.
//!
//! **Streaming** (`stream`). `*`, `Filter`, `Map`, `FlatMap`, `ArrayCoerce`
//! and slices with non-negative bounds stream element by element through
//! sinks. Materialising (negative indices, negative slice bounds, the final
//! result) is O(n).

mod stream;
#[cfg(test)]
mod tests;
mod value;

pub(crate) use stream::stream;
pub(crate) use value::{each, eval, link};
