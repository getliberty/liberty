//! Integration tests for `liberty-groq`: one binary, one module per area.

mod alloc;
mod eval;
mod harness;
mod limits;
mod properties;
mod query_cache;
mod scaling;
mod sharing_cases;
mod suite_load;
mod suite_parse;
mod suite_reads;
mod suite_sharing;
mod value_properties;
