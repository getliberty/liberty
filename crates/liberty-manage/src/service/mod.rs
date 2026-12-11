//! The service pipeline every front end calls: the call's context
//! (`context`), where it came from (`client`), a command's behaviour
//! (`handler`) and the [`Call`] it runs as, its I/O (`port`), the
//! pipeline itself (`pipeline`), who calls and what it holds
//! (`standing`), the confirmation of a destructive command (`confirm`), the
//! handler shapes of whole kinds of commands (`shape`: reads; `removal`: a
//! command that deletes one row) and dispatch by catalog name
//! (`dispatch`).

mod client;
mod confirm;
mod context;
mod dispatch;
mod handler;
mod pipeline;
mod port;
mod removal;
mod shape;
mod standing;

pub use client::ClientKey;
pub use confirm::{Confirm, ConfirmAnswer, ConfirmQuestion, RowIdentity};
pub use context::{CallContext, Channel, Mode, Outcome, RequestId};
pub(crate) use dispatch::{
    Runner, content_runner, content_write_runner, groq_explain_runner, invitation_runner, runner,
};
pub(crate) use handler::target_gone;
pub use handler::{Applied, Call, Handler, Validate};
pub use pipeline::Service;
pub use port::{ManageTx, MembershipSource};
pub(crate) use removal::{Removal, Removing};
pub(crate) use shape::{LARGEST_PAGE, ReadCommand, Shape, Shaped, page_limit};
