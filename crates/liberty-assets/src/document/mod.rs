//! Asset documents (`sanity.imageAsset`, `sanity.fileAsset`): the type
//! the ports carry and the builders (M4 Task A9).

mod asset_document;
mod metadata_json;
mod url;

pub use asset_document::AssetDocument;
pub(crate) use asset_document::{AssetFields, file_asset, image_asset};
pub(crate) use metadata_json::ImageFacts;
pub use url::{PublicCdnUrl, PublicCdnUrlError};
