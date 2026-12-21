//! Multi-node release scheduler integration tests (`FOR UPDATE SKIP LOCKED`,
//! claim TTL recovery, runtime grant re-check, failure handling, `EXPLAIN`;
//! M5 Task R2).

mod claims;
mod errors;
mod explain;
mod grants;
mod park;
mod stranded;
