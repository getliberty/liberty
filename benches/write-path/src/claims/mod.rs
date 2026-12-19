//! The WPD §13 claims, each turned into a check against the running
//! server (`write-path claims`); `run` prints one verdict per claim.

mod claim8;
mod run;
mod send;
mod server;
mod snapshot;

pub(crate) use run::claims;
