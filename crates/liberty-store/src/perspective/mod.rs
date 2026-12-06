//! Perspectives: which stored rows a read presents and how (task R2).

mod keys;
mod overlay;
mod parse;
mod present;
mod rank;

pub use overlay::overlay;
pub(crate) use overlay::overlay_with_shape;
pub(crate) use parse::{ScanRoom, parse_body};
pub use present::present;
pub(crate) use rank::Shape;
