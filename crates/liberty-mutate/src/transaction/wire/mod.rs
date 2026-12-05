//! The wire form of mutations: `/data/mutate`'s mutation objects decoded
//! into typed [`crate::Mutation`]s.
//!
//! - `decode`: the entry point and its errors.
//! - `encode`: typed mutations written back as mutation objects.
//! - `delete`: the `delete` object.
//! - `value_de`: a serde deserializer over a parsed value.

mod decode;
mod delete;
mod encode;
mod value_de;

pub use decode::{
    MutationDecodeError, MutationDecodeErrorKind, decode_action_patch, decode_mutations,
    decode_patch_ops,
};
