//! Generated identifiers, the one home that mints them: a create without a
//! full `_id` gets a UUID (v7, time-ordered) through [`IdGenerator`], a
//! keyless array item a 12-hex-digit `_key` (Studio's `randomKey(12)`
//! shape), and a commit the client named no transaction for gets
//! [`new_transaction_id`]. Core draws no randomness and reads no clock
//! (`TransactionId::from` a UUID), so the minting lives here, the lowest
//! crate every writer (store, assets, api) depends on, beside
//! `SystemClock`.

use liberty_core::TransactionId;
use liberty_mutate::IdGenerator;
use liberty_value::Str;
use uuid::Uuid;

/// A fresh document id: a hyphenated UUID v7, so ids sort by creation
/// time. What a create without a full `_id` gets, and what a server-side
/// write (a comment, its thread) names a new document. O(1).
pub fn new_document_id() -> String {
    Uuid::now_v7().hyphenated().to_string()
}

/// The id of a transaction the client sent none for: a UUID v7, so ids
/// sort by creation time. O(1).
pub fn new_transaction_id() -> TransactionId {
    TransactionId::from(Uuid::now_v7())
}

/// Random identifiers from the OS-seeded thread RNG.
pub(crate) struct RandomIds;

impl IdGenerator for RandomIds {
    fn document_id(&mut self) -> Str {
        Str::from(new_document_id())
    }

    fn array_key(&mut self) -> Str {
        // 48 random bits, as 12 hex digits.
        let bits = rand::random::<u64>() >> 16;
        Str::from(format!("{bits:012x}"))
    }
}

#[cfg(test)]
mod tests {
    use liberty_mutate::IdGenerator;

    use super::{RandomIds, new_document_id, new_transaction_id};

    #[test]
    fn keys_are_twelve_hex_digits_and_ids_are_document_ids() {
        let key = RandomIds.array_key();
        assert_eq!(key.len(), 12);
        assert!(key.chars().all(|c| c.is_ascii_hexdigit()));
        let id = RandomIds.document_id();
        assert!(id.parse::<liberty_core::DocumentId>().is_ok(), "{id}");
    }

    /// Minted ids are UUID v7 text and sort by creation time.
    #[test]
    fn minted_ids_are_time_ordered_uuids() {
        let (first, second) = (new_document_id(), new_document_id());
        assert_eq!(first.len(), 36);
        assert!(first < second, "{first} then {second}");
        let (a, b) = (new_transaction_id(), new_transaction_id());
        assert!(a.as_str() < b.as_str());
        assert_eq!(a.as_str().as_bytes()[14], b'7', "{a:?}");
    }
}
