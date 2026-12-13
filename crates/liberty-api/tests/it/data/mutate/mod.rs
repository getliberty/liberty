//! `/data/mutate` over a real database.
//!
//! - `answers`: what Studio and `@sanity/client` send, and what they read.
//! - `hosted`: the answers recorded from the hosted API (oracle fixtures).
//! - `admission`: the commit limits and what a commit holds while it runs.
//! - `operations`: each mutation kind, the URL parameters and API versions.
//! - `support`: the requests the tests share.

mod admission;
mod answers;
mod hosted;
mod operations;
mod support;
