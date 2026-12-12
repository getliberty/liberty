//! Cross-cutting request handling, outermost first: response compression,
//! request id and trace span, host resolution, CORS, resource bounds.

pub(crate) mod body_deadline;
pub(crate) mod bounds;
pub(crate) mod compression;
pub(crate) mod cors;
pub(crate) mod host;
pub(crate) mod trace;
