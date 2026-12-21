//! Execution of image requests, split so that caches can be consulted
//! before any pixel work:
//!
//! 1. [`AssetMeta::probe`] (or stored upload metadata): header facts.
//! 2. [`prepare`]: parameters + [`AssetMeta`] + `Accept` → [`Prepared`]
//!    (passthrough, `fm=json`, output format, plan; the cache key on
//!    demand). No bytes needed.
//! 3. [`execute`]: stored bytes + [`Prepared`] → body. Passthrough returns the
//!    stored [`bytes::Bytes`] itself.
//!
//! [`transform`] runs all three. The pixel stages ([`decode`], [`render`],
//! [`encode`]) are public for benchmarks. `cost` is the memory model:
//! what one decode and one whole render hold at their peak, which `probe`,
//! `prepare` and `decode` admit against.

mod cache_key;
mod cost;
mod error;
mod execute;
mod options;
mod pixels;
mod prepare;
mod probe;
mod write;

pub(crate) use cost::RenderShape;
pub use cost::{DecodeCost, PixelLayout, decode_budget};
pub use error::{ExecError, HeaderError, HeaderErrorKind, MetadataIssues};
pub use execute::{execute, transform};
pub use options::ExecOptions;
pub use pixels::{Coding, Decoded, McuShape, Rendered, decode, render};
pub(crate) use pixels::{crop_resize, to_srgb};
pub use prepare::{Action, Prepared, prepare};
pub use probe::{AssetMeta, sniff};
pub use write::{encode, encode_avif};
