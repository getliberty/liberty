//! The migration corpus's generated files (`probes::migration`): tiny
//! images and files, and the document near the size cap, built from code
//! alone (no randomness), so the committed bytes are reproducible. `cargo
//! xtask oracle corpus` writes them; a test fails when the committed files
//! differ from what [`write`] would write.
//!
//! The encoders are written here rather than taken from `image`,
//! `jpeg-encoder` or `webp` (all workspace dependencies): a recorded asset's
//! id is the SHA-1 of its bytes, so the bytes must not move when a
//! dependency's encoder changes its output in a version bump.
//!
//! - `files`: the table of generated files and the shape each covers.
//! - `png`, `gif`, `jpeg`, `webp`: the minimal encoders.
//! - `bits`: the LSB-first bit writer GIF and WebP share.
//! - `write`: writing the assets into the corpus.

mod bits;
mod files;
mod gif;
mod jpeg;
mod png;
mod webp;
mod write;

#[cfg(test)]
pub(crate) use files::BIG_DOCUMENT_PADDING_BYTES;
pub(crate) use files::{BIG_DOCUMENT, DOCUMENTS, FILES};
pub(crate) use write::write;
