//! The listen family: `GET /v{v}/data/listen/{dataset}`.
//!
//! ## Modules
//!
//! - `params`: the URL parameters ([`ListenParams`]).
//! - `events`: the server-sent events ([`ListenEvent`] and its payloads);
//!   history lines reuse their [`Effects`].

mod events;
mod params;

pub use events::{
    ChannelError, Disconnect, Effects, ListenEvent, ListenVisibility, ListenerName, MutationEvent,
    ResetPayload, Transition,
};
pub use params::ListenParams;
