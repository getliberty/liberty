//! The JSON wire format: one flat array of opcodes followed by their parameters.

mod decode;
mod encode;
mod serde_impl;

pub(crate) use decode::decode;
pub(crate) use encode::encode;
