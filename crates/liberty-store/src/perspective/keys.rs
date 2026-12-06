//! Attribute names that nearly every stored document repeats, from
//! Sanity's own vocabulary (system attributes, references, Portable Text):
//! one [`Key`] each, which the body parser and [`super::present`] clone
//! instead of allocating the name again (audit
//! `groq/read-path-allocation-shape`). User-chosen names are never added.
//!
//! The table is per thread: a [`Key`] is an `Arc<str>`, and one process-wide
//! table made every parse on every thread clone and drop the same reference
//! counts, which measured slower under 8 concurrent requests.
//! A thread's table is made on its first
//! use and lives as long as the thread.

use liberty_groq::Key;

/// The shared names; [`ID`] and [`ORIGINAL_ID`] index it.
const NAMES: [&str; 15] = [
    "_id",
    "_originalId",
    "_type",
    "_rev",
    "_createdAt",
    "_updatedAt",
    "_key",
    "_ref",
    "_weak",
    "asset",
    "children",
    "markDefs",
    "marks",
    "style",
    "text",
];

/// `_id`, a presented document's (base) id.
pub(super) const ID: usize = 0;
/// `_originalId`, the stored id an overlay presents.
pub(super) const ORIGINAL_ID: usize = 1;

thread_local! {
    static SHARED: [Key; NAMES.len()] = NAMES.map(Key::from);
}

/// The shared key at `index` of the table ([`ID`], [`ORIGINAL_ID`]).
pub(super) fn shared(index: usize) -> Key {
    SHARED.with(|keys| keys[index].clone())
}

/// The key for `name`: this thread's shared one, or a new one.
/// `O(|NAMES|)` comparisons (a length mismatch ends each at once), then one
/// allocation only for a name not shared.
pub(super) fn key(name: &str) -> Key {
    SHARED
        .with(|keys| keys.iter().find(|key| key.as_str() == name).cloned())
        .unwrap_or_else(|| Key::from(name))
}
