//! Output format selection and quality defaults.
//!
//! Precedence: `fm` wins; otherwise `auto=format` picks AVIF (only when the
//! [`FormatPolicy`] allows it) or WebP if `Accept` lists them explicitly;
//! otherwise the source format is kept (TIFF becomes JPEG or PNG).

mod accept;
mod format;
mod quality;
mod select;

pub use accept::accepts;
pub(crate) use format::PARAM_EXPECTED;
pub use format::{OutputFormat, SourceFormat};
pub use quality::quality;
pub use select::{FormatChoice, FormatPolicy, select_format};
