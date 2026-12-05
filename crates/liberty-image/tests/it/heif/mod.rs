//! HEIF (AVIF, HEIC) header facts.
//! - `build`: a HEIF writer for the tests.
//! - `fields`: optional field widths, `infe` versions, brand precedence.
//! - `hostile`: unusual and hostile box layouts.
//! - `probe`: sniffing and sizing.

pub(crate) mod build;
mod fields;
mod hostile;
mod probe;
