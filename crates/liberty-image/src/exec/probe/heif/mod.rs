//! HEIF (AVIF, HEIC): the format from the `ftyp` brands and the displayed
//! size and alpha from the `meta` box, in one walk (`probe`), without a
//! decoder (plan Q7: served as stored, like SVG).
//!
//! The facts follow ISO/IEC 23008-12: the primary item (`pitm`) and its
//! properties (`ipma` → `ipco`); its `ispe` is the size (a `grid` has its
//! own), an `irot` of one or three quarter turns swaps the sides (`imir`
//! does not); alpha is an auxiliary item (`auxl` reference to the primary)
//! whose `auxC` names an alpha plane. Prior art: mp4parse-rust
//! (`mp4parse/src/lib.rs`: `read_avif`, the `auxl` + `is_alpha` check) and
//! libheif (`libheif/box.cc`: `Box_ipma`, `Box_ispe`, `Box_irot`,
//! `Box_auxC`); the technique, not the code.
//!
//! Bounded by `ImageLimits`: the `meta` box is at most
//! `max_heif_meta_bytes`, a walk splits at most `max_heif_boxes` boxes; the
//! `ftyp` body is at most 4 KiB and nesting is fixed.
//! O(top-level boxes + meta bytes + a log a) time for `a` property
//! associations, O(meta bytes) memory.
//!
//! - `boxes`: box framing and the field cursor.
//! - `error`: `HeifError`, and how it becomes an `ExecError`.
//! - `items`: the item index of a `meta` box and its queries.
//! - `read`: `probe`, the brands and the facts of the primary item.

mod boxes;
mod error;
mod items;
mod read;

pub(crate) use error::HeifError;
pub(crate) use read::{HeifFacts, probe};
