//! The inert endpoint family: a table of fixed answers and their one
//! handler.

mod handler;
mod table;

pub(crate) use table::ENDPOINTS;
