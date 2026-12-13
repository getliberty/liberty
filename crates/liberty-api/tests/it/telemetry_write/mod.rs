//! Write path telemetry (OBS-9) over a seeded store; neither signal names
//! a tenant, document or transaction.
//!
//! - `commit`: `liberty.commit.duration` by its closed result (a reused
//!   transaction id and a rejected mutation included).
//! - `listen`: a listener event's delivery lag from the commit.
//! - `upload`: an upload's asset document commit.

mod commit;
mod listen;
mod upload;
