//! The executable schema: a deploy specification as a validated GraphQL
//! schema (`definitions.rs` builds the AST, `type_refs.rs` resolves type
//! references, `scalars.rs` is the one scalar table) plus the compile facts
//! of its fields (`index.rs`).

mod definitions;
mod executable;
mod index;
mod scalars;
#[cfg(test)]
mod tests;
mod type_refs;

pub use executable::ExecutableSchema;
pub(crate) use index::{InputFields, ReadKind, RootQuery};
