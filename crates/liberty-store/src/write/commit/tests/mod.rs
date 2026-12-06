//! The commit loop's steps against PostgreSQL, where a race must be
//! placed between two steps (the integration tests see only whole
//! commits). Human review: transactions and concurrency.
//!
//! - `fixture`: the store, dataset and step-by-step writer.
//! - `authorize`: write-authorization hook invocation on every plan (M5-F1).
//! - `selection`: query selections against a concurrent writer (S1).
//! - `landing`: which answers schedule the sequencer.
//! - `outcome`: the outcome of a commit whose connection failed (S2).

mod authorize;
mod fixture;
mod landing;
mod outcome;
mod selection;
