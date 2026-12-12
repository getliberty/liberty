//! `GET /v{v}/data/listen/{dataset}`: server-sent
//! events. A listener opens with `welcome` (`welcomeback` for a resume
//! the log still covers, `reset` for one it does not), then receives a
//! `mutation` event per matching document change from the node's
//! listener hub (`liberty_listen::Hub`), with `:` keep-alives between.
//!
//! Credentials fail as HTTP 400/401 before the stream starts; never 403.
//! Request problems (unknown parameters, a query that does not parse, a
//! missing dataset) are a `channelError` event on a 200 stream, carrying
//! the body the HTTP error would have, which `@sanity/client` turns into a
//! fatal `ChannelError` (`src/data/eventsource.ts`, `extractErrorMessage`).
//!
//! Read access (SEC-6, human review): events pass the caller's
//! `read_access` for the dataset, the rule the query path uses: an
//! anonymous caller sees only root ids of a public dataset, nothing of a
//! private one. An authenticated listener is re-authorized when its
//! project's access generation moves (`reauthorize`).
//!
//! No task is spawned: the stream lives in the response body, so it ends
//! when the connection does, releasing its [`ListenerSlot`] (past
//! `max_listeners` open streams a new listener is a 503) and its
//! subscription.
//!
//! # Modules
//!
//! - `handler`: the endpoint, and the response a listener gets.
//! - `open`: the request as a subscription and its opening events.
//! - `stream`: the subscription as SSE events, and how it ends.
//! - `reauthorize`: an open listener checked again when its project's
//!   access generation moves (a membership changed), and ended when its
//!   access did.
//! - `sse`: HTTP body and idle keep-alives.
//! - `chunks`: shared mutation payloads and SSE field encoding.

mod chunks;
mod handler;
mod open;
mod reauthorize;
mod sse;
mod stream;

pub(in crate::routes) use handler::answer_with;
pub(super) use handler::{ENDPOINT, listener_name};
pub(in crate::routes) use open::open_for_handle;
pub(super) use open::{LAST_EVENT_ID, Request};
pub(in crate::routes) use reauthorize::{ReauthEnd, Reauthorize};
pub(in crate::routes) use sse::Opened;
pub(super) use sse::{Event, json};
pub(super) use stream::map_events;

#[cfg(feature = "testing")]
pub use chunks::frame_mutation;
