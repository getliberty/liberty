//! Variable/argument value conversion and GraphQL input coercion with bounded recursion.

mod convert;
mod resolve;

pub(super) use convert::{apollo_map_to_serde, serde_map_to_apollo};
pub(super) use resolve::{arg_named_type, resolve_field_arg, resolve_int_arg};
