//! Patches: the typed model, its wire format, compilation and application.
//!
//! Ported from `@sanity/mutator` 6.26.0, MIT; see `THIRD-PARTY-NOTICES`.

mod apply;
mod compile;
mod distinct;
mod kind;
mod model;
mod read;
mod walk;
mod wire;

pub use apply::{Report, apply, apply_patch, apply_patches, apply_with_report};
pub use compile::CompiledPatch;
pub use kind::{PatchOp, PatchOpKind};
pub use model::{InsertOp, InsertPosition, Patch, PathMap, Target};
pub use read::ActionPatch;
pub(crate) use read::{PatchOps, Selected, read_selecting};
pub(crate) use wire::write_target;
