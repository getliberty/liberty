//! Typed request extractors: handlers receive scope as types, never as raw
//! headers or path strings; plus the input rules extractors and handlers
//! share (`scope::settings`).
//! - `auth`: caller identity authentication and browser cookie selection.
//! - `request`: head-only extractor macro, raw query string and JSON/raw bodies.
//! - `scope`: host, path segments, perspective, document ids and settings rules.

mod auth;
mod request;
mod scope;

pub use auth::RequestIdentity;
pub(crate) use auth::{
    CheckedIdentity, HostCaller, ProjectCaller, ProjectCallerSource, authenticate_parts, cookie,
    credentials, request_project,
};
pub(crate) use request::{
    BodyBytes, JsonBody, QueryParams, RawQuery, caused_by, from_parts_extractor, parse_json,
    ready_from,
};
pub use scope::{ApiVersion, DatasetName, ProjectHost};
pub(crate) use scope::{
    CheckedProject, GraphqlTag, Host, HostDataset, PathDataset, ProjectPath, RawIds, check_count,
    check_key, check_value, decode, distinct_keys, ids, param, perspective, raw_param, validation,
};
