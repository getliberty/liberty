//! [`QueryCache`](liberty_groq::QueryCache): a kept query is the one
//! `parse_in` gives, its key holds every input compiling reads and nothing
//! an evaluation binds, and its memory stays within its byte bounds.
//!
//! - `fixture`: caches, contexts, documents and the fresh compile to
//!   compare with.
//! - `keys`: hits, misses and one test per input of the key.
//! - `bounds`: eviction by bytes, admission, errors, deadlines, threads.
//! - `stats`: the hit, miss and eviction counts.
//! - `weight`: the weight estimate against the allocator.

mod bounds;
mod fixture;
mod keys;
mod stats;
mod weight;
