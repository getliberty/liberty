//! Webhook delivery end to end: hooks created through the management
//! pipeline (as the local operator), documents committed through the
//! store, the workers' passes driven by hand, and a loopback receiver
//! ([`receiver`]). Loopback is reachable the way an operator makes it so:
//! `hook.allow_network` ([`Lake::allow`]); no test switch.
//!
//! - `harness`: [`Lake`](harness::Lake) and the reads; `workers`: one
//!   node's workers driven by hand; `receiver`: the loopback receiver and
//!   the scripted resolver.
//! - `fires`: what fires, with which headers and body (signature,
//!   filter, projection, update, delete, work counts).
//! - `retries`: retry with the same key, giving up, the log reads.
//! - `network`: DNS rebinding and redirects, a receiver that never answers.
//! - `nodes`: restart, two workers on one database, order per hook; races
//!   (a hook created while transactions commit, one request in flight per
//!   hook, a cursor two nodes reach at once).
//! - `metrics`: each attempt's duration and result, a delivery's lag.
//! - `matching`: over random transactions, a hook fires exactly where a
//!   listener with the same filter sees the change (one change model).
//! - `failures`: a hook that does not open, a rule over its budget, a
//!   failed hook read beside attempts in flight, an unreadable message.

mod failures;
mod fires;
mod harness;
mod matching;
mod metrics;
mod network;
mod nodes;
mod receiver;
mod retries;
mod workers;
