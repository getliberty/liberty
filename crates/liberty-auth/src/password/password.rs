//! Secret password and PHC password-hash newtypes with redacted `Debug`
//! output, memory zeroization on drop, and typed verification outcomes. Human review: auth.

use std::fmt;

use zeroize::{Zeroize, ZeroizeOnDrop};

/// A plaintext user password. Wiped from memory on drop and never printed in
/// `Debug`.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct Password(String);

impl Password {
    /// Wraps a non-empty password; returns [`PasswordError::Empty`] on empty input.
    pub fn new(raw: impl Into<String>) -> Result<Self, PasswordError> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(PasswordError::Empty);
        }
        Ok(Self(raw))
    }

    /// Exposes the plaintext bytes for hashing and verification inside this crate.
    pub(crate) fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

/// Never prints the plaintext password.
impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        liberty_core::fmt_redacted("Password", f)
    }
}

/// An encoded Argon2id PHC password hash string (`public.users.password_hash`).
/// Never prints its bytes in `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct PasswordHash(String);

impl PasswordHash {
    /// Wraps a non-empty PHC password hash string.
    pub fn new(phc: impl Into<String>) -> Result<Self, PasswordError> {
        let phc = phc.into();
        if phc.is_empty() {
            return Err(PasswordError::InvalidHash("empty password hash".to_owned()));
        }
        Ok(Self(phc))
    }

    /// The PHC string for storage in `public.users.password_hash`.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Never prints the password hash.
impl fmt::Debug for PasswordHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        liberty_core::fmt_redacted("PasswordHash", f)
    }
}

/// Outcome of verifying a [`Password`] against a stored [`PasswordHash`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verified {
    /// The password matches and the hash already uses the configured parameters.
    Match,
    /// The password matches, but the stored hash uses outdated parameters and
    /// should be rehashed and persisted on login.
    MatchNeedsRehash,
    /// The password does not match the stored hash.
    Mismatch,
}

/// Why password validation, hashing or verification failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PasswordError {
    /// A plaintext password was empty.
    #[error("password must not be empty")]
    Empty,
    /// Configured Argon2id parameters or verify permit count in
    /// [`AuthLimits`](liberty_core::AuthLimits) are invalid.
    #[error("invalid Argon2id parameters: {0}")]
    InvalidParams(String),
    /// A stored password hash could not be parsed as a valid PHC string.
    #[error("invalid password hash: {0}")]
    InvalidHash(String),
    /// Argon2id hashing failed.
    #[error("password hashing failed: {0}")]
    HashFailed(String),
    /// All [`AuthLimits::verify_permits`](liberty_core::AuthLimits::verify_permits)
    /// slots are currently occupied (non-blocking backpressure).
    #[error("too many password verifications in flight")]
    Busy,
    /// The blocking-pool task running Argon2id panicked or was cancelled.
    #[error("password verification task failed: {0}")]
    TaskFailed(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_and_hash_debug_never_leak_secrets() {
        let pw = Password::new("correct-horse-battery-staple").unwrap();
        let pw_debug = format!("{pw:?}");
        assert_eq!(pw_debug, "Password(<redacted>)");
        assert!(!pw_debug.contains("correct-horse"));

        let hash = PasswordHash::new("$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA").unwrap();
        let hash_debug = format!("{hash:?}");
        assert_eq!(hash_debug, "PasswordHash(<redacted>)");
        assert!(!hash_debug.contains("c2FsdA"));
        assert!(!hash_debug.contains("aGFzaA"));
    }

    #[test]
    fn empty_password_and_hash_are_rejected() {
        assert_eq!(Password::new(""), Err(PasswordError::Empty));
        assert!(matches!(
            PasswordHash::new(""),
            Err(PasswordError::InvalidHash(_))
        ));
    }
}
