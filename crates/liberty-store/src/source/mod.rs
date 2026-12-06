//! `PgSource`: the `liberty_groq::DocumentSource` over PostgreSQL.

mod bridge;
mod cursor;
mod failure;
mod lookup;
mod pg_source;
mod scan_log;
mod self_check;
mod snapshot;
mod stored;

pub(crate) use bridge::Bridge;
pub use pg_source::PgSource;
pub(crate) use snapshot::{Snapshot, begin_sql, read_snapshot_begin};
