//! The asset CDN: `/images/{project}/{dataset}/…` and
//! `/files/{project}/{dataset}/…`, served on the API host (and, from M4
//! Task A13, on the CDN host).

mod endpoints;
mod file;
mod image;
mod response;

pub(crate) use endpoints::ENDPOINTS;
