//! `LoginSecret`: the per-start secret the dev login requires, so only
//! someone who saw the server's terminal (or the Studio `cargo xtask dev`
//! generated) can start a login.
//!
//! **Security (human review; security audit 2026-12-03, SEC-3 round 2):**
//! a loopback bind and a `localhost` Host do not prove the caller is local:
//! a proxy on the same machine (`proxy_pass http://localhost:…`) forwards
//! remote callers with a `localhost` Host. The secret is what a remote
//! caller cannot know. It is at least [`LoginSecret::MIN_LEN`] bytes of
//! URL-unreserved characters (it travels as the last path segment of the
//! login URL) with at least [`LoginSecret::MIN_DISTINCT`] different
//! characters (refuses `aaaa…` or `abab…`, typed by hand; a hex secret of
//! 32 random bytes has fewer only with odds below 10^-11), compared by SHA-256 digest in constant time, never printed
//! by `Debug`, and generated from 32 random bytes of the same CSPRNG as the
//! dev token when none is given.

use crate::secret::{Secret, SecretDigest, SecretTooShort};

/// A dev login secret, never printed by `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct LoginSecret(Secret);

/// Why a configured login secret is unusable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LoginSecretError {
    /// The secret is shorter than [`LoginSecret::MIN_LEN`] bytes.
    #[error(
        "the dev login secret must be at least {} bytes long",
        LoginSecret::MIN_LEN
    )]
    TooShort,
    /// The secret has a character that is not URL-unreserved, so it cannot
    /// be one path segment as it is.
    #[error("the dev login secret may only contain A-Z, a-z, 0-9, '-', '.', '_' and '~'")]
    NotUnreserved,
    /// The secret has fewer than [`LoginSecret::MIN_DISTINCT`] different
    /// characters: a pattern, not a random value.
    #[error(
        "the dev login secret must have at least {} different characters (use a random value)",
        LoginSecret::MIN_DISTINCT
    )]
    TooUniform,
}

impl LoginSecret {
    /// The shortest secret accepted, in bytes (more than 128 bits of random
    /// unreserved characters: beyond online guessing).
    pub const MIN_LEN: usize = Secret::MIN_LEN;

    /// The fewest different characters accepted: a cheap check against
    /// hand-typed patterns, not an entropy estimate.
    pub const MIN_DISTINCT: usize = 10;

    /// Validates `secret`.
    pub fn new(secret: String) -> Result<Self, LoginSecretError> {
        let secret = Secret::new(secret).map_err(|SecretTooShort| LoginSecretError::TooShort)?;
        let text = secret.expose();
        if !text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
        {
            return Err(LoginSecretError::NotUnreserved);
        }
        // Unreserved characters are ASCII: one bit per byte value.
        let seen = text.bytes().fold(0_u128, |seen, b| seen | (1 << b));
        if (seen.count_ones() as usize) < Self::MIN_DISTINCT {
            return Err(LoginSecretError::TooUniform);
        }
        Ok(Self(secret))
    }

    /// A fresh secret: 32 bytes from the thread-local CSPRNG (`rand`,
    /// seeded from the OS), hex-encoded (64 characters).
    pub fn generate() -> Self {
        Self(Secret::generate())
    }

    /// The secret text, for the one place that shows it: the login URL the
    /// server prints to its terminal.
    pub fn expose(&self) -> &str {
        self.0.expose()
    }

    /// The digest [`LoginSecretDigest::admits`] compares against.
    pub(crate) fn digest(&self) -> LoginSecretDigest {
        LoginSecretDigest(self.0.digest())
    }
}

/// Never prints the secret.
impl std::fmt::Debug for LoginSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        Secret::fmt_redacted("LoginSecret", f)
    }
}

/// The SHA-256 digest of a login secret: all the dev login keeps.
#[derive(Clone, Copy)]
pub(crate) struct LoginSecretDigest(SecretDigest);

impl LoginSecretDigest {
    /// Whether `presented` is the secret, compared in constant time
    /// ([`SecretDigest`]).
    pub(crate) fn admits(&self, presented: &str) -> bool {
        self.0.admits(presented)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "test-secret-0123456789abcdefghijk";

    #[test]
    fn a_secret_is_long_and_url_safe() {
        assert!(LoginSecret::new(SECRET.into()).is_ok());
        assert_eq!(
            LoginSecret::new("short".into()),
            Err(LoginSecretError::TooShort)
        );
        let with_slash = format!("{SECRET}/x");
        assert_eq!(
            LoginSecret::new(with_slash),
            Err(LoginSecretError::NotUnreserved)
        );
        // Fewer than ten different characters is a pattern.
        for pattern in ["a".repeat(40), "ab".repeat(20), "012345678".repeat(4)] {
            assert_eq!(
                LoginSecret::new(pattern.clone()).map(drop),
                Err(LoginSecretError::TooUniform),
                "{pattern}"
            );
        }
        assert!(LoginSecret::new("0123456789".repeat(4)).is_ok());
        let generated = LoginSecret::generate();
        assert_eq!(generated.expose().len(), 64);
        assert!(LoginSecret::new(generated.expose().to_owned()).is_ok());
        assert_ne!(generated, LoginSecret::generate());
    }

    #[test]
    fn only_the_secret_itself_is_admitted() {
        let digest = LoginSecret::new(SECRET.into()).unwrap().digest();
        assert!(digest.admits(SECRET));
        assert!(!digest.admits(""));
        assert!(!digest.admits(&SECRET[..SECRET.len() - 1]));
        assert!(!digest.admits(&format!("{SECRET}x")));
    }

    #[test]
    fn debug_never_shows_the_secret() {
        let shown = format!("{:?}", LoginSecret::new(SECRET.into()).unwrap());
        assert_eq!(shown, "LoginSecret(<redacted>)");
    }
}
