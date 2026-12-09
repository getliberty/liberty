//! The validity window of a signed token. Human review required: clock skew.
//!
//! The issuer's clock may run ahead of ours, so a token minted a moment ago
//! can carry an `iat` or `nbf` in our future. Tolerate a bounded skew for
//! those two claims only. Expiry stays exact: skew never extends a token's
//! lifetime, it can only shorten it by the skew.

/// The most an issuer's clock may run ahead of this server's, in seconds.
/// RFC 7519 §4.1.5 allows "some small leeway"; 60 s matches common libraries.
pub(super) const CLOCK_SKEW_SECONDS: u64 = 60;

/// Signed time claims in seconds since the Unix epoch. `nbf` is 0 when absent.
#[derive(Clone, Copy)]
pub(super) struct Window {
    pub(super) issued_at: u64,
    pub(super) not_before: u64,
    pub(super) expires: u64,
}

impl Window {
    /// Whether a token is usable at `now`: issued and valid no later than
    /// `now` plus the skew, and not yet expired (`exp` itself is expired).
    pub(super) fn admits(self, now: u64) -> bool {
        let horizon = now.saturating_add(CLOCK_SKEW_SECONDS);
        self.issued_at <= horizon && self.not_before <= horizon && now < self.expires
    }
}

#[cfg(test)]
mod tests {
    use super::{CLOCK_SKEW_SECONDS as SKEW, Window};

    #[test]
    fn tolerates_issuer_clock_skew_but_never_extends_expiry() {
        let now = 1_000;
        let at = |issued_at, not_before, expires| {
            Window {
                issued_at,
                not_before,
                expires,
            }
            .admits(now)
        };
        assert!(at(now, 0, now + 1));
        assert!(at(now + SKEW, now + SKEW, now + 300));
        assert!(!at(now + SKEW + 1, 0, now + 300));
        assert!(!at(now, now + SKEW + 1, now + 300));
        assert!(!at(now - 10, 0, now));
        assert!(!at(now - 10, 0, now - 1));
        assert!(
            Window {
                issued_at: u64::MAX,
                not_before: 0,
                expires: u64::MAX
            }
            .admits(u64::MAX - 1)
        );
    }
}
