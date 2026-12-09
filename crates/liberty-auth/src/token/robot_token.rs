//! [`RobotToken`]: a robot's API token. The `token.*` management commands
//! create robots and their tokens (the one write path, with policy and
//! audit). The token text is shown once, to whoever created it; only its
//! digest is stored.

use std::fmt;

use crate::secret::Secret;

/// A robot's API token: 256 random bits as 64 lowercase hex characters
/// (the dev token's generator), wiped on drop, never printed by `Debug`.
/// Only its SHA-256 digest is stored (`robots.token_sha256`).
#[derive(Clone, PartialEq, Eq)]
pub struct RobotToken(Secret);

impl RobotToken {
    /// A fresh token from the OS-seeded CSPRNG.
    pub fn generate() -> Self {
        Self(Secret::generate())
    }

    /// The token text, for the one answer that hands it out.
    pub fn expose(&self) -> &str {
        self.0.expose()
    }

    /// The digest the robot row stores and is looked up by.
    pub fn sha256(&self) -> [u8; 32] {
        *self.0.digest().as_bytes()
    }
}

/// Never prints the token.
impl fmt::Debug for RobotToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Secret::fmt_redacted("RobotToken", f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn robot_token_is_256_random_bits_redacted_with_a_stable_digest() {
        let (a, b) = (RobotToken::generate(), RobotToken::generate());
        assert_eq!(a.expose().len(), 64);
        assert!(a.expose().bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(a, b);
        assert_ne!(a.sha256(), b.sha256());
        assert_eq!(a.sha256(), crate::token_sha256(a.expose()));
        assert_eq!(format!("{a:?}"), "RobotToken(<redacted>)");
    }
}
