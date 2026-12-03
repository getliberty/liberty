//! The request text memory's sizing rules on [`HttpLimits`]: what one
//! byte of text costs once parsed, and one client address's part of the
//! pool (`liberty-api` `admission::body_memory` enforces both).

use super::HttpLimits;

impl HttpLimits {
    /// What one byte of buffered request text may cost of `body_memory`
    /// once parsed, its own byte included (`liberty-api`
    /// `admission::body_memory` charges it). Measured, not computed
    /// (`liberty-api` `benches/parse/budget.rs`). The worst shape is a query
    /// parameter of deeply nested one-element arrays, `[[[…0…]]],…`, as
    /// `serde_json::Value`s (72 bytes each with `preserve_order`), where
    /// every two bytes of text make a `Vec` of the minimum capacity 4: 145
    /// bytes per byte of requested heap, the text and a growing `Vec`'s
    /// old block included. The charge adds a quarter for the allocator's
    /// rounding (`mimalloc` keeps four size classes per power of two), so
    /// 184. Mutate and actions bodies (`liberty_value::Value`) peak at 49.
    pub const PARSED_BYTES_PER_TEXT_BYTE: usize = 184;

    /// Where the pool allows it, one client address holds at most
    /// `body_memory` divided by this (SEC-AB r2 review N2: at least eight
    /// addresses before the pool is full).
    pub const BODY_MEMORY_SHARES: usize = 8;

    /// The bytes `text` bytes of request text may cost once parsed: the
    /// smallest `body_memory_per_client` (and so `body_memory`) that admits
    /// such a request (saturating).
    pub const fn body_memory_for(text: usize) -> usize {
        text.saturating_mul(Self::PARSED_BYTES_PER_TEXT_BYTE)
    }

    /// One client address's part of a `body_memory` pool whose largest
    /// request text is `text`: a [`Self::BODY_MEMORY_SHARES`]th of the
    /// pool, raised to one largest request ([`Self::body_memory_for`]),
    /// at most the pool. `O(1)`.
    pub const fn body_share(body_memory: usize, text: usize) -> usize {
        let share = body_memory / Self::BODY_MEMORY_SHARES;
        let one = Self::body_memory_for(text);
        let share = if share > one { share } else { one };
        if share < body_memory {
            share
        } else {
            body_memory
        }
    }
}
