//! Reconstructing a non-empty object.
//!
//! Candidates are left objects that are either a request's primary or share
//! all fields but one with the target. Per candidate, every target field is
//! either an alias (an equal value somewhere in the candidate, copied over) or
//! rebuilt through a sub-request against the candidate's field of that key.
//! The candidate object is then either copied (and pruned) or started blank,
//! whichever leaves fewer fields to touch.

mod assemble;
mod reconstruct;
