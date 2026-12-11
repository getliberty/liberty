//! Management routes run a catalog command through the one management
//! pipeline. Human review: host isolation, credential checks and admission.
//! - `service`: the bound service and principal resolver.
//! - `bearer`: admission by the management resolver's bearer proof; a
//!   data-plane identity (including a dev override) never suffices.
//! - `project`: admission of Sanity's own management routes by the
//!   data-plane identity they always accepted, as a one-project member.
//! - `route`: the command an endpoint declares, bound per request.
//! - `call`: the bound call a handler runs.
//! - `answers`: refused calls as HTTP answers.

mod answers;
mod bearer;
mod call;
mod project;
mod route;
mod service;

pub(crate) use answers::Answers;
pub(super) use bearer::check;
pub(crate) use call::{IntoDelete, ManagementCall, delete_with};
pub(super) use project::admit;
pub(crate) use route::{Admission, ManagementRoute, MethodCommands};
pub(crate) use service::Management;
