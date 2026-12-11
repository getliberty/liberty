//! Caller authentication and browser cookie extractors.
//! - `cookie`: unambiguous browser cookie selection.
//! - `identity`: authenticated caller identity per resolved project.

mod cookie;
mod identity;

pub(crate) use cookie::cookie;
pub use identity::RequestIdentity;
pub(crate) use identity::{
    CheckedIdentity, HostCaller, ProjectCaller, ProjectCallerSource, authenticate_parts,
    credentials, request_project,
};
