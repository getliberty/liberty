//! Raw 256-bit session token newtype (backed by [`Secret`], redacted
//! `Debug`) and issued session receipt. Human review: auth.

use std::fmt;

use liberty_core::Timestamp;
use uuid::Uuid;

use crate::secret::Secret;

/// A session token returned once after login. Only its purpose-specific
/// [digest](crate::PasswordSession::digest) is persisted. Backed by [`Secret`]:
/// wiped on drop, compared in constant time, and never printed in `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionToken(Secret);

impl SessionToken {
    /// Generates a fresh 256-bit random session token from the OS-seeded CSPRNG.
    pub fn generate() -> Self {
        Self(Secret::generate())
    }

    /// Wraps a session token string.
    pub fn new(raw: impl Into<String>) -> Self {
        Self(Secret::from_raw(raw.into()))
    }

    /// Exposes the raw token text for the issuing transport.
    pub fn expose(&self) -> &str {
        self.0.expose()
    }

    /// The unprefixed digest for Studio bearer sessions only.
    pub fn sha256(&self) -> [u8; 32] {
        *self.0.digest().as_bytes()
    }
}

/// Never prints the raw session token.
impl fmt::Debug for SessionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Secret::fmt_redacted("SessionToken", f)
    }
}

/// A newly issued session: its database row id, one-time [`SessionToken`] and
/// expiry instant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedSession {
    /// Session row id (`public.sessions.session_id`, `UUIDv7`).
    pub session_id: Uuid,
    /// Raw session token (redacted in `Debug`).
    pub token: SessionToken,
    /// When the session expires.
    pub expires_at: Timestamp,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_token_and_issued_session_debug_never_leak_secret() {
        let token = SessionToken::new("ol_sess_super_secret_token");
        assert_eq!(format!("{token:?}"), "SessionToken(<redacted>)");
        let issued = IssuedSession {
            session_id: Uuid::nil(),
            token,
            expires_at: Timestamp::from_micros(0).unwrap(),
        };
        let shown = format!("{issued:?}");
        assert!(shown.contains("SessionToken(<redacted>)"));
        assert!(!shown.contains("super_secret"));
    }

    #[test]
    fn generated_session_token_is_256_bits_with_deterministic_digest() {
        let a = SessionToken::generate();
        let b = SessionToken::generate();
        assert_eq!(a.expose().len(), 64);
        assert!(a.expose().bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(a, b);
        assert_ne!(a.sha256(), b.sha256());
        assert_eq!(a.sha256(), SessionToken::new(a.expose()).sha256());
    }
}
