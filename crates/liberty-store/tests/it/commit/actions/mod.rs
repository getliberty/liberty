//! `Store::commit` of document actions (plan task W6b). Human review:
//! transactions and concurrency (family locks, the re-check, the guards).
//!
//! - `flow`: what an action request writes and logs, its typed refusals,
//!   and publish and unpublish racing edits; the action builders.
//! - `interleavings`: a write committed between an action's read and its
//!   commit.
//! - `reads`: what the read step fetches for a wide family.
//! - `starvation`: an action whose family changes before every attempt
//!   still commits (its last attempt locks first).

pub(crate) mod flow;
mod interleavings;
mod reads;
mod starvation;
