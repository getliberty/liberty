//! Single secret primitive for this crate: [`Secret`] (256-bit OS-seeded
//! CSPRNG generation, minimum-length validation, constant-time equality,
//! memory zeroization on drop, and redacted `Debug`) and [`SecretDigest`]
//! (32-byte SHA-256 digest with constant-time comparison and redacted
//! `Debug`). Closes audit `auth/secret-primitive-thrice`.
//!
//! **Security (human review):** a secret is never persisted in plaintext,
//! only its [`SecretDigest`]. Where this crate compares secrets in memory
//! (dev tokens, login secrets, dev-login sids) it compares [`SecretDigest`]s
//! via `subtle::ConstantTimeEq`: fixed length (32 bytes) and `ct_eq` reads
//! every byte, so timing reveals nothing about how much of a presented
//! secret matched.
//!
//! Database-backed tokens (`robots`, `sessions`) are matched by
//! unique-index equality on the SHA-256 of a 256-bit random secret. That is
//! timing-safe by construction: learning leading digest bytes still leaves a
//! SHA-256 preimage problem, and callers cannot choose digest bytes.

use std::fmt;
use std::hash::{Hash, Hasher};

use sha2::{Digest, Sha256};
use subtle::{Choice, ConstantTimeEq};
use zeroize::{Zeroize, ZeroizeOnDrop};

/// Why a configured secret failed the common length rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SecretTooShort;

/// A secret text value: at least [`Secret::MIN_LEN`] bytes when constructed
/// from user configuration, or 256 random bits (64 lowercase hex characters)
/// when generated. Wiped on drop, compared in constant time, and never
/// printed by `Debug`.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub(crate) struct Secret(String);

impl Secret {
    /// Minimum length of a configured secret, in bytes (> 128 bits of random
    /// visible ASCII: beyond online guessing).
    pub(crate) const MIN_LEN: usize = 32;

    /// Raw entropy of a generated secret, in bytes (256 bits).
    pub(crate) const RANDOM_BYTES: usize = 32;

    /// Validates that `raw` meets [`Self::MIN_LEN`].
    pub(crate) fn new(raw: String) -> Result<Self, SecretTooShort> {
        if raw.len() < Self::MIN_LEN {
            return Err(SecretTooShort);
        }
        Ok(Self(raw))
    }

    /// Wraps an already-issued secret text without re-enforcing [`Self::MIN_LEN`].
    pub(crate) fn from_raw(raw: String) -> Self {
        Self(raw)
    }

    /// Generates a fresh 256-bit secret from the OS-seeded thread-local
    /// CSPRNG (`rand`), encoded as 64 lowercase hex characters (visible ASCII
    /// and URL-unreserved).
    pub(crate) fn generate() -> Self {
        let mut bytes: [u8; Self::RANDOM_BYTES] = rand::random();
        let encoded = hex::encode(bytes);
        bytes.zeroize();
        Self(encoded)
    }

    /// Exposes the secret text for the single boundary that hands it out
    /// (terminal print, redirect fragment, one-time token/session response).
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }

    /// The SHA-256 digest of this secret.
    pub(crate) fn digest(&self) -> SecretDigest {
        SecretDigest::of(&self.0)
    }

    /// Formats a wrapper type with its value redacted (`TypeName(<redacted>)`).
    pub(crate) fn fmt_redacted(type_name: &str, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        liberty_core::fmt_redacted(type_name, f)
    }
}

impl ConstantTimeEq for Secret {
    fn ct_eq(&self, other: &Self) -> Choice {
        self.0.as_bytes().ct_eq(other.0.as_bytes())
    }
}

impl PartialEq for Secret {
    fn eq(&self, other: &Self) -> bool {
        self.ct_eq(other).into()
    }
}

impl Eq for Secret {}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Self::fmt_redacted("Secret", f)
    }
}

/// Computes the 32-byte SHA-256 digest of a presented token secret, for
/// database lookups in `public.robots` and `public.sessions`.
pub fn token_sha256(token: &str) -> [u8; 32] {
    *SecretDigest::of(token).as_bytes()
}

/// Non-secret session label for detecting identity changes across browser tabs.
/// This domain is disjoint from both the cookie storage key and bearer inputs.
pub fn console_session_tag(cookie: &str) -> String {
    hex::encode(scoped_digest(b"\xffliberty.console.tag.v1\0", cookie))
}

/// Fixed-width browser cookie suffix. Never reflect submitted state into a header.
/// This public label selects an attempt. Only the independent binding proves it.
pub fn oidc_attempt_tag(state: &str) -> String {
    hex::encode(&scoped_digest(b"\xffliberty.oidc.attempt.v1\0", state)[..16])
}

/// Binary prefix outside the UTF-8 input domain of bearer token hashing.
pub(crate) fn console_digest(cookie: &str) -> [u8; 32] {
    scoped_digest(b"\xffliberty.console.session.v1\0", cookie)
}

fn scoped_digest(domain: &[u8], cookie: &str) -> [u8; 32] {
    Sha256::new()
        .chain_update(domain)
        .chain_update(cookie.as_bytes())
        .finalize()
        .into()
}

/// The 32-byte SHA-256 digest of a secret's text. Equality is constant time;
/// the bytes are never printed by `Debug` (a short secret's digest can be
/// brute-forced).
#[derive(Clone, Copy)]
pub(crate) struct SecretDigest([u8; 32]);

impl SecretDigest {
    /// Computes the SHA-256 digest of `secret`.
    pub(crate) fn of(secret: &str) -> Self {
        Self(scoped_digest(b"", secret))
    }

    /// Wraps raw 32-byte SHA-256 digest bytes (e.g., for cache invalidation).
    pub(crate) const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Whether `presented` hashes to this digest, as a `subtle::Choice`.
    pub(crate) fn matches(&self, presented: &str) -> Choice {
        Self::of(presented).ct_eq(self)
    }

    /// Whether `presented` hashes to this digest (constant time).
    pub(crate) fn admits(&self, presented: &str) -> bool {
        self.matches(presented).into()
    }

    /// The raw 32-byte digest for database lookups and storage.
    pub(crate) const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl ConstantTimeEq for SecretDigest {
    fn ct_eq(&self, other: &Self) -> Choice {
        self.0.ct_eq(&other.0)
    }
}

/// Constant time ([`ConstantTimeEq`]), so a map keyed by digests compares
/// keys without a timing signal.
impl PartialEq for SecretDigest {
    fn eq(&self, other: &Self) -> bool {
        self.ct_eq(other).into()
    }
}

impl Eq for SecretDigest {}

impl Hash for SecretDigest {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl fmt::Debug for SecretDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Secret::fmt_redacted("SecretDigest", f)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Instant;

    use super::*;
    use crate::dev::{DevLogin, DevToken, LoginSecret};
    use crate::session::SessionToken;

    #[test]
    fn console_tag_is_neither_a_credential_nor_a_database_lookup_key() {
        let session = SessionToken::generate();
        let secret = session.expose();
        let tag = console_session_tag(secret);
        // A failed assertion must not print the token or its digests.
        let console = hex::encode(console_digest(secret));
        let studio = hex::encode(session.sha256());
        assert!(![secret, &console, &studio].contains(&tag.as_str()));
        let collision = console_digest(&tag) == console_digest(secret);
        assert!(!collision);
    }

    #[test]
    fn token_compare_is_constant_time_over_digests() {
        let digest = SecretDigest::of("secret-text");
        assert!(bool::from(digest.matches("secret-text")));
        assert!(digest.admits("secret-text"));
        for near in ["Secret-text", "secret-texu", "", "secret-text "] {
            assert!(!bool::from(digest.matches(near)), "{near:?}");
            assert!(!digest.admits(near), "{near:?}");
        }
        assert_eq!(digest, SecretDigest::of("secret-text"));
        assert_ne!(digest, SecretDigest::of("other"));
        // A short secret's digest can be brute-forced: never printed.
        assert_eq!(format!("{digest:?}"), "SecretDigest(<redacted>)");
    }

    #[test]
    fn generated_secrets_are_256_bit_hex_redacted_and_constant_time() {
        let (a, b) = (Secret::generate(), Secret::generate());
        assert_eq!(a.expose().len(), 64);
        assert!(a.expose().bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(a, b);
        assert!(bool::from(a.ct_eq(&a.clone())));
        assert!(!bool::from(a.ct_eq(&b)));
        assert_eq!(format!("{a:?}"), "Secret(<redacted>)");
        assert!(a.digest().admits(a.expose()));
        assert!(!a.digest().admits(b.expose()));
    }

    /// Audit `auth/secret-primitive-thrice`: every secret type in this crate
    /// wraps `secret::Secret` and `secret::SecretDigest` — no second SHA-256
    /// digest or secret-generation helper exists in `liberty-auth/src`.
    #[test]
    fn every_secret_uses_the_one_primitive() {
        let dev_token = DevToken::generate();
        let login_secret = LoginSecret::generate();
        let dev_login = DevLogin::new(dev_token.clone(), &login_secret);
        let sid = dev_login.issue(Instant::now()).unwrap();
        let session_token = SessionToken::generate();

        for (label, text, debug) in [
            ("DevToken", dev_token.expose(), format!("{dev_token:?}")),
            (
                "LoginSecret",
                login_secret.expose(),
                format!("{login_secret:?}"),
            ),
            ("SessionId", sid.as_str(), format!("{sid:?}")),
            (
                "SessionToken",
                session_token.expose(),
                format!("{session_token:?}"),
            ),
        ] {
            assert_eq!(text.len(), Secret::RANDOM_BYTES * 2, "{label} length");
            assert!(
                text.bytes().all(|b| b.is_ascii_hexdigit()),
                "{label} must be hex"
            );
            assert_eq!(debug, format!("{label}(<redacted>)"), "{label} Debug");
            assert!(!debug.contains(text), "{label} leaked in Debug");
        }
        assert_eq!(
            session_token.sha256(),
            *SecretDigest::of(session_token.expose()).as_bytes()
        );

        // Structural check: no other non-test module in `liberty-auth/src`
        // imports `sha2` or calls `hex::encode`.
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut stack = vec![src];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("rs")
                    || path.file_name().and_then(|n| n.to_str()) == Some("secret.rs")
                {
                    continue;
                }
                let content = std::fs::read_to_string(&path).unwrap();
                let prod = content.split("#[cfg(test)]").next().unwrap_or(&content);
                assert!(
                    !prod.contains("Sha256"),
                    "{} must hash via secret::SecretDigest",
                    path.display()
                );
                assert!(
                    !prod.contains("hex::encode"),
                    "{} must generate secrets via secret::Secret",
                    path.display()
                );
            }
        }
    }
}
