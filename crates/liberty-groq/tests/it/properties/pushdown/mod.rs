//! Generated queries evaluate the same against a source that applies
//! everything a scan request lets it (the constraints, and the slice when
//! there is no residual; `eval::pushdown`) as against [`MemorySource`],
//! which applies nothing. A constraint that drops a document the filter
//! keeps, a residual reported as none, or a slice applied twice or at the
//! wrong positions changes a result here.
//!
//! The filters mix every shape `eval::pushdown::constraints` translates
//! (comparisons either way round, `in` arrays and paths, `defined`, `!`,
//! `&&`, `||`, constants, a match-everything `text::query`) with parts it
//! must leave as residual, over documents with missing, null, mixed-type
//! and nested values.
//!
//! - `source`: the pushing source, the documents and the runners;
//! - `generated`: the generated queries and the property;
//! - `costs`: what pushing costs in steps, and what is never pushed.

mod costs;
mod generated;
mod source;
