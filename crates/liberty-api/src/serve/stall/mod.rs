//! [`Stalls`]: a connection whose client takes its responses too slowly, or
//! not at all (security audit 2026-12-03, SEC-2; review R5 rounds 2 to 4,
//! N1 and N3).
//!
//! A client that never reads, never opens its HTTP/2 flow-control window,
//! or takes a byte now and then would otherwise hold its connection, the
//! connection's permit and a whole response in memory for ever. Three rules
//! bound it:
//!
//! - **the socket** ([`WriteWatch`], [`Stall::Socket`]): a write has been
//!   waiting for the kernel for `response_write_stall` (an HTTP/1 client
//!   that stopped reading, once the kernel's buffers are full). Drops the
//!   connection.
//! - **a stalled body** ([`Progress`](registry::Progress),
//!   [`Stall::Body`]): data of an open response has waited `response_write_stall` with no frame taken. hyper
//!   asks for the next frame only once it can send the last one, so an
//!   HTTP/2 stream without window stops taking frames while the socket
//!   stays writable. A listener whose client takes nothing stalls although
//!   its heartbeats keep coming: progress is a frame taken, never a frame
//!   produced. A stalled stream is never polled again, so only dropping the
//!   connection ends it. [`connection`](super::connection) checks these two
//!   every quarter of `response_write_stall`.
//! - **a slow body** ([`Registration::too_slow`]): while its data waits, a
//!   body must be taken at `min_response_rate` on average after the rate's
//!   grace (Kestrel's `MinResponseDataRate`). It is checked when hyper polls
//!   the body, which then fails: hyper resets only that HTTP/2 stream
//!   (`RST_STREAM`) and ends an HTTP/1 connection.
//!
//! **What a whole-connection drop costs:** every other stream of that
//! HTTP/2 connection ends with it: the Studio's listener (it reconnects)
//! and, behind a proxy that multiplexes many users onto one HTTP/2
//! connection, other users' requests. Only a stream that is never polled
//! again forces it; a slow stream is reset alone.
//!
//! A body waiting on its own data (a listener between events) is not
//! measured. A response of one chunk or less ends its body when hyper
//! takes it, so data waiting in hyper's HTTP/2 send buffer is not watched;
//! `max_connection_age` and `max_requests_per_connection` bound that
//! (`connection.rs`).
//!
//! A query result must be sent whole by its completion deadline
//! (`min_result_rate`, [`CompletionDeadline`]), or its connection drops.
//!
//! # Modules
//!
//! - `deadline`: [`CompletionDeadline`] and a connection's watch over them.
//! - `registry`: [`Stalls`], the connection's clock and its open bodies
//!   ([`Registration`]); the socket, body and rate rules, what the rate
//!   counts and which rule binds at the defaults.
//! - `watch`: [`WriteWatch`], the I/O adapter that feeds the socket rule.

mod deadline;
mod registry;
mod watch;

pub(crate) use deadline::{CompletionDeadline, Unsent};
pub(super) use registry::{Registration, Stall, Stalls};
pub(super) use watch::WriteWatch;
