//! Memory an evaluation may keep for reuse without failing, in bytes: the
//! cache of shared values (`eval::reuse`, `QueryLimits::memory.cache`) and
//! the join domains and indexes (`eval::join`, `memory.join`). Unlike the
//! [`Budget`](super::Budget), running out is not an error: what does not
//! fit is not kept, and the node is evaluated as without the cache.

/// The bytes one memory share may still hold. Nothing is kept past it.
#[derive(Debug)]
pub(crate) struct Share(u64);

impl Share {
    pub(crate) const fn new(bytes: u64) -> Self {
        Self(bytes)
    }

    /// Takes `count` bytes; `false`, taking nothing, when fewer are left.
    pub(crate) fn reserve(&mut self, count: u64) -> bool {
        match self.0.checked_sub(count) {
            Some(left) => {
                self.0 = left;
                true
            }
            None => false,
        }
    }

    /// The bytes still left.
    pub(crate) const fn left(&self) -> u64 {
        self.0
    }

    /// Returns `count` reserved bytes.
    pub(crate) fn give_back(&mut self, count: u64) {
        self.0 = self.0.saturating_add(count);
    }
}

#[cfg(test)]
mod tests {
    use super::Share;

    #[test]
    fn reserves_only_what_is_left_and_takes_it_back() {
        let mut allowance = Share::new(10);
        assert!(allowance.reserve(7));
        assert!(!allowance.reserve(4));
        assert!(allowance.reserve(3));
        allowance.give_back(5);
        assert!(allowance.reserve(5));
        assert!(!allowance.reserve(1));
    }
}
