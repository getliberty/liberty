//! Asset upload DTOs: query parameters and the response (M4 Task A9).

mod upload_params;
mod upload_response;

pub use upload_params::{AssetSource, MetaSelection, UploadParamError, UploadParams};
pub use upload_response::UploadResponse;
