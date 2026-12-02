//! JSON text in and out, with JavaScript's number text and escaping.

#[cfg(feature = "serde_json_convert")]
mod convert;
mod format;
mod nul;
mod parse;
mod serialize;
mod surrogate;
mod write;

pub use format::JsFormatter;
pub use nul::json_nul_at;
pub use parse::MAX_DEPTH;
pub use write::write_json_string;
