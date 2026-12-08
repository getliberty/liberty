//! The query read path (task R2): perspectives in SQL, pushdown properties,
//! the GROQ sort key and differential runs against `MemorySource`.

pub(crate) mod dataset;
mod overlay_sql;
mod plans;
mod pushdown_props;
mod query_props;
mod snapshot_open;
mod sort_key;
mod suite_pg;
