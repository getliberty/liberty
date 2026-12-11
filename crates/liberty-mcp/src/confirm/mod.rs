//! A person confirms a destructive tool call: the pipeline runs one only
//! when `confirm` names the id it deletes and the row the question was
//! about (`Confirm::Answered`), and the adapter fills `confirm` only from a
//! person's elicitation answer, never from the model's arguments.
//! The question names the command, the id and where it lives (`place`),
//! because a bare id such as a dataset name is the same in every project.
//!
//! - `question.rs`: the question, its one-field form, and judging an answer.
//! - `channel.rs`: how this client can be asked, if at all.
//! - `session.rs`: a session client (protocol ≤ 2025-11-25) is asked inline
//!   with `elicitation/create`.
//! - `round_trip.rs`: a 2026-07-28 client gets `InputRequiredResult` with a
//!   sealed request state and calls again with the answer.
//!
//! A client that can be asked neither way gets a tool error and nothing
//! runs: fail closed, with no echo-token fallback a model could answer
//! alone.

mod channel;
mod question;
mod round_trip;
mod session;

pub(crate) use channel::{Channel, channel};
pub(crate) use question::{Confirmation, form, unavailable};
pub use round_trip::RequestStateKey;
pub(crate) use round_trip::{Binding, StateSeal};
pub(crate) use session::ask;
