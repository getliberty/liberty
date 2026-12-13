//! The users endpoint family: its table and one module per endpoint.
//! - `labels`: Studio role labels shared by user and project endpoints.

mod by_id;
mod endpoints;
mod keyvalue;
mod labels;
mod me;

pub(crate) use endpoints::ENDPOINTS;
pub(crate) use labels::{RoleLabels, TitleBudget};
