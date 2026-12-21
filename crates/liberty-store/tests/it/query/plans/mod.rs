//! What the planner pushes and what PostgreSQL makes of it: the shared
//! cases, the plans, the operator's indexes, the fallbacks, and what the fallbacks report
//! (`redaction`).

pub(crate) mod cases;
mod fallback;
mod indexes;
mod long_key;
mod pushdown;
mod redaction;
