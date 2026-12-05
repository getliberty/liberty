//! Header-only facts about a stored asset: format, oriented size, alpha
//! and animation. Nothing here decodes pixels.

mod animation;
mod heif;
mod meta;
mod sniff;

pub(crate) use heif::HeifError;
pub use meta::AssetMeta;
pub use sniff::sniff;
