//! Selection collection, directive evaluation, and GROQ projection emission.

mod collect;
mod emit;

pub(super) use collect::{CollectedFields, collect_fields};
pub(super) use emit::{CompileCtx, compile_projection};
