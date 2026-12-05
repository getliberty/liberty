//! Conformance with the upstream implementations: their fixtures, and the
//! export for the mendoza-js cross-check.

mod exports;
mod fixtures;
mod go;
mod js;
mod malformed;

pub(crate) use fixtures::{go_cases, js_cases};
