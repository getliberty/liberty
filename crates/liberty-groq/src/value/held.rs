//! What a container holds in memory (SEC-1, I1): the one home of the
//! bytes the store's parser and the evaluation budget charge for every
//! array and object they build, besides each value's own
//! [`Value::HELD_BYTES`].
//!
//! Both build containers by pushing into buffers that grow by doubling,
//! so the charge bounds the peak while a container is built, not only
//! what it keeps: a buffer of `c` slots grows by allocating `2c` and
//! copying, `3c` alive at once, and an array's buffer is copied into its
//! `Arc<[Value]>` at the end (`cap + n`, under `3n`). Every figure comes
//! from `size_of` of the types that hold it; the allocation-peak tests
//! (`liberty-store` `perspective::present`) check the bound against a
//! counting allocator.

use super::{Key, Object, Value};

/// Slots one buffer element may take at the peak of its growth: the old
/// buffer and the doubled one alive while copied.
const GROWTH_SLOTS: u64 = 3;

/// One value's slot in an array's buffer.
const SLOT: u64 = size_of::<Value>() as u64;

/// One entry of an object's ordered entries: the hash, the key and the
/// value (`indexmap`'s bucket).
const ENTRY: u64 = size_of::<(usize, Key, Value)>() as u64;

/// One slot of an object's hash index: the entry's position and its
/// control byte.
const INDEX_SLOT: u64 = size_of::<usize>() as u64 + 1;

/// Index slots per attribute at the peak of the index's growth: a table
/// is at most 7/8 full, so after doubling it has under `16/7` slots per
/// attribute, and the old table (half that) is alive while rehashed:
/// under `24/7`, so 4.
const INDEX_SLOTS: u64 = 4;

/// The control bytes a hash index carries past its slots (one SIMD group,
/// 16 bytes on x86-64, 8 on aarch64).
const INDEX_TAIL: u64 = 16;

/// The reference counts of a key's text (`Arc<str>`); the text itself is
/// counted as the stored body's bytes.
const KEY_HEADER: u64 = 2 * size_of::<usize>() as u64;

/// A container a value is built into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Container {
    /// An array (`Arc<[Value]>`), built in a `Vec`.
    Array,
    /// An object (`Arc<Object>`).
    Object,
}

impl Container {
    /// Bytes this container holds with no elements, besides its own
    /// [`Value::HELD_BYTES`]: an array's buffer starts at four slots, an
    /// object's map lives in its `Arc` with an index of at least one
    /// group. `O(1)`.
    pub const fn empty_bytes(self) -> u64 {
        match self {
            // The first four slots, past the 3 per element charged below.
            Self::Array => 2 * SLOT,
            Self::Object => size_of::<Object>() as u64 + INDEX_TAIL,
        }
    }

    /// Bytes each element (attribute) adds, its value's
    /// [`Value::HELD_BYTES`] included: an element's slot through the
    /// buffer's growth; an attribute's entry through the entries' growth,
    /// its index slots and its key's header. `O(1)`.
    pub const fn element_bytes(self) -> u64 {
        let own = Value::HELD_BYTES;
        match self {
            // The value's own slot is one of the three.
            Self::Array => own + (GROWTH_SLOTS - 1) * SLOT,
            Self::Object => own + GROWTH_SLOTS * ENTRY + INDEX_SLOTS * INDEX_SLOT + KEY_HEADER,
        }
    }

    /// Bytes a container of `elements` elements holds besides its own
    /// [`Value::HELD_BYTES`] (its elements' included), saturating. `O(1)`.
    pub const fn bytes(self, elements: u64) -> u64 {
        self.empty_bytes()
            .saturating_add(elements.saturating_mul(self.element_bytes()))
    }
}

#[cfg(test)]
mod tests {
    use super::Container;
    use crate::Value;

    /// The figures on the 64-bit targets this runs on: a value is 24
    /// bytes, an entry 48, an object's map 72.
    #[test]
    fn the_charges_follow_the_layouts() {
        assert_eq!(Container::Array.element_bytes(), Value::HELD_BYTES + 48);
        assert_eq!(
            Container::Object.element_bytes(),
            Value::HELD_BYTES + 144 + 36 + 16
        );
        assert_eq!(Container::Object.empty_bytes(), 72 + 16);
        assert_eq!(
            Container::Array.bytes(3),
            48 + 3 * Container::Array.element_bytes()
        );
    }
}
