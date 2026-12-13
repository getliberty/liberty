//! The projects endpoint family: its table and one module per endpoint.

mod acl;
mod create;
mod datasets;
mod embeddings;
mod endpoints;
mod features;
mod grants;
mod preference_list;
mod preferences;
mod project;
mod schemas;

pub(crate) use endpoints::ENDPOINTS;
