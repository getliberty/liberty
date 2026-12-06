//! Pushdown ordering, sort-key indexes and long-key index splitting.

mod index_ddl;
mod index_use;
mod long_key;
mod sql;

pub use index_ddl::{SortKeyIndex, index_ddl};
pub use index_use::SortKeyIndexes;
pub(crate) use index_use::index_driven;
pub(crate) use long_key::split_select;
pub(crate) use sql::{Order, order_by, utf16_order};
