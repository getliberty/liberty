//! Transaction planning over an in-memory source.
//!
//! - `memory`: the in-memory source, id generator and planning helpers.
//! - `build`: building mutations and reading plans.
//! - `order`, `create`, `select`, `fields`: the mutation rules of
//!   one test each.
//! - `clock`: `_createdAt`/`_updatedAt` validation and the H3 clamp.
//! - `executed`: what the store needs beyond writes (the mutation per
//!   result, source errors by mutation, owned plans, the source contract).
//! - `wire`: decoding mutation objects from the request body.
//! - `props`: a transaction planned at once equals its mutations planned
//!   one by one.

mod build;
mod clock;
mod create;
mod executed;
mod fields;
pub(crate) mod memory;
mod order;
mod props;
mod select;
mod wire;
