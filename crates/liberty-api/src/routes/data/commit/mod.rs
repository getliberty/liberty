//! What the write endpoints share (`/data/mutate` and `/data/actions`):
//! who may write, the admission every commit passes before its body is
//! read, and the answer to a refused commit. Human review: the write gate
//! and admission.
//!
//! # Modules
//!
//! - `gate`: the write gate (401 anonymous, 403 without write grants).
//! - `admitted`: [`Admitted`], a gated caller holding a commit permit.
//! - `body`: the JSON body parsed, and a generated transaction id.
//! - `failure`: a refused commit as an `ApiError`.
//! - `wrong_id`: the hosted texts for a wrong id in an action.

mod admitted;
mod body;
mod failure;
mod gate;
mod wrong_id;

pub(super) use admitted::Admitted;
pub(super) use body::parse_body;
pub(in crate::routes) use failure::{WriteEndpoint, commit_error, invalid_action};
pub(in crate::routes) use gate::author;
pub(in crate::routes::data) use gate::author_of;
