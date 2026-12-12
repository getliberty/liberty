//! `/v{version}/assets/{kind}/{dataset}`: image and file uploads (M4 Task
//! A12): the endpoint table (`endpoints`), the typed request read from the
//! head (`upload_request`) and the handler (`upload`).

mod endpoints;
mod upload;
mod upload_request;

pub(crate) use endpoints::ENDPOINTS;
