//! `->`: `resolve` reads the referenced document, `batch` fetches the
//! documents a map's `->`s read once per chunk of elements.

mod batch;
mod resolve;

pub(crate) use batch::{ChunkBuffer, Consumer, Prefetched, map, prefetch};
pub(crate) use resolve::{eval, resolve};
