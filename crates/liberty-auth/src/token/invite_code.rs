//! [`InviteCode`]: the single-use code that accepts a project invitation
//! (task MU3). Backed by [`Secret`]: 256 random bits, shown once to the
//! inviter, wiped on drop, never printed by `Debug`; only its SHA-256
//! digest is stored (`public.invitations.code_sha256`), so a unique-index
//! lookup finds it (timing-safe by construction, see `secret.rs`).
//! Human review: auth.

use std::fmt;

use crate::secret::Secret;

/// An invitation's accept code.
#[derive(Clone, PartialEq, Eq)]
pub struct InviteCode(Secret);

impl InviteCode {
    /// A fresh 256-bit code from the OS-seeded CSPRNG.
    pub fn generate() -> Self {
        Self(Secret::generate())
    }

    /// Wraps a presented code.
    pub fn new(raw: impl Into<String>) -> Self {
        Self(Secret::from_raw(raw.into()))
    }

    /// The code's text, for the one answer that hands it out.
    pub fn expose(&self) -> &str {
        self.0.expose()
    }

    /// The digest the invitation stores and is looked up by.
    pub fn sha256(&self) -> [u8; 32] {
        *self.0.digest().as_bytes()
    }
}

/// Never prints the code.
impl fmt::Debug for InviteCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Secret::fmt_redacted("InviteCode", f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_code_is_256_random_bits_redacted_with_a_stable_digest() {
        let a = InviteCode::generate();
        let b = InviteCode::generate();
        assert_eq!(a.expose().len(), 64);
        assert!(a.expose().bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(a, b);
        assert_ne!(a.sha256(), b.sha256());
        assert_eq!(a.sha256(), InviteCode::new(a.expose()).sha256());
        assert_eq!(format!("{a:?}"), "InviteCode(<redacted>)");
    }
}
