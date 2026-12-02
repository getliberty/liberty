//! Insertion-ordered objects: one shared allocation, linear lookup up to 32
//! keys, a lazily built hash index above. `unique`: the duplicate-key rule
//! for entries of any value type.

mod builder;
mod dedupe;
mod map;
mod order;
mod unique;

pub use builder::ObjectBuilder;
pub(crate) use dedupe::Dedupe;
pub use map::Object;
pub use order::KeysUtf16Order;
pub use unique::UniqueEntries;
