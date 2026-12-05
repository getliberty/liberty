//! Key order of the reference: UTF-16 code units, as mendoza-js sorts keys,
//! written the obvious way (no fast path) to stay independent of the crate.

use std::cmp::Ordering;

pub(super) fn compare_keys(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}
