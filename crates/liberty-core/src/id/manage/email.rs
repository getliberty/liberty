//! An e-mail address as an account or an invitation holds it: the one rule
//! every front end, the store and the command schemas share (`users.email`,
//! `invitations.email`, `invite.create`).
//!
//! Enforces a valid `local@domain` shape matching hosted Sanity's invite
//! validation: non-empty, no whitespace or ASCII control characters (NUL
//! included), single `@`, non-empty local part, non-empty domain with at
//! least one `.` and non-empty labels, and at most
//! [`KeyColumnBounds::MAX_EMAIL_BYTES`] bytes (254 bytes, RFC 3696 errata,
//! well below PostgreSQL's B-tree key limit).

use std::fmt;
use std::str::FromStr;

use crate::KeyColumnBounds;

/// The whitespace an address may not start or end with. Every other one is
/// an ASCII control character, refused anywhere, but for the space.
const EDGE_WHITESPACE: [char; 4] = [' ', '\t', '\n', '\r'];

/// An e-mail address that may be stored: see the module documentation.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EmailAddress(Box<str>);

/// Why a text is not an [`EmailAddress`]. Never echoes the address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EmailError {
    /// The e-mail address was empty.
    #[error("e-mail address must not be empty")]
    Empty,
    /// The e-mail address had leading or trailing whitespace.
    #[error("e-mail address must not have leading or trailing whitespace")]
    Untrimmed,
    /// The e-mail address contained an ASCII control character (including NUL).
    #[error("e-mail address must not contain control characters")]
    ControlChar,
    /// The e-mail address exceeded [`EmailAddress::MAX_BYTES`].
    #[error("e-mail address is {len} bytes long; at most {max} bytes are allowed")]
    TooLong {
        /// Actual byte length.
        len: usize,
        /// Maximum allowed byte length.
        max: usize,
    },
    /// The e-mail address did not have a valid `local@domain` shape.
    #[error("e-mail address must be a valid email")]
    InvalidFormat,
}

impl EmailAddress {
    /// The longest address, in bytes.
    pub const MAX_BYTES: usize = KeyColumnBounds::MAX_EMAIL_BYTES;

    /// Checks `text` against the rule without keeping it: for a caller that
    /// stores the text it was given (`O(n)`).
    pub fn check(text: &str) -> Result<(), EmailError> {
        if text.is_empty() {
            return Err(EmailError::Empty);
        }
        if text.len() > Self::MAX_BYTES {
            return Err(EmailError::TooLong {
                len: text.len(),
                max: Self::MAX_BYTES,
            });
        }
        if text != text.trim_matches(EDGE_WHITESPACE) {
            return Err(EmailError::Untrimmed);
        }
        if text.bytes().any(|byte| byte.is_ascii_control()) {
            return Err(EmailError::ControlChar);
        }
        if text.chars().any(char::is_whitespace) {
            return Err(EmailError::InvalidFormat);
        }
        let Some((local, domain)) = text.split_once('@') else {
            return Err(EmailError::InvalidFormat);
        };
        if local.is_empty()
            || domain.is_empty()
            || domain.contains('@')
            || !domain.contains('.')
            || domain.split('.').any(str::is_empty)
        {
            return Err(EmailError::InvalidFormat);
        }
        Ok(())
    }

    /// The address.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for EmailAddress {
    type Err = EmailError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::check(text).map(|()| Self(text.into()))
    }
}

impl fmt::Display for EmailAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The JSON Schema pattern of the rule: non-empty local part, single `@`,
/// and dot-separated non-empty domain labels, with no whitespace or control
/// characters anywhere.
#[cfg(feature = "schemars")]
pub(crate) const PATTERN: &str =
    "^[^\\s\\x00-\\x1F\\x7F@]+@[^\\s\\x00-\\x1F\\x7F@.]+(?:\\.[^\\s\\x00-\\x1F\\x7F@.]+)+$";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_bounds_and_whitespace_rules() {
        assert_eq!(EmailAddress::check("alice@example.test"), Ok(()));
        assert_eq!(EmailAddress::check("alice+tag@sub.example.co.uk"), Ok(()));
        assert_eq!(EmailAddress::check(""), Err(EmailError::Empty));
        assert_eq!(EmailAddress::check(" a@b.test"), Err(EmailError::Untrimmed));
        assert_eq!(
            EmailAddress::check("a@b.test\n"),
            Err(EmailError::Untrimmed)
        );
        assert_eq!(
            EmailAddress::check("a\0@b.test"),
            Err(EmailError::ControlChar)
        );
        // Malformed email shapes.
        for bad in [
            "not-an-email",
            "not an email",
            "user@",
            "@example.test",
            "user@localhost",
            "user@.example.test",
            "user@example.test.",
            "user@example..test",
            "a@b@example.test",
            "a b@example.test",
        ] {
            assert_eq!(
                EmailAddress::check(bad),
                Err(EmailError::InvalidFormat),
                "expected invalid email for {bad:?}"
            );
        }
        assert_eq!(EmailAddress::MAX_BYTES, 254);
        let suffix = "@example.test";
        let longest = format!(
            "{}{suffix}",
            "a".repeat(EmailAddress::MAX_BYTES - suffix.len())
        );
        assert_eq!(longest.len(), EmailAddress::MAX_BYTES);
        assert_eq!(EmailAddress::check(&longest), Ok(()));
        let too_long = format!(
            "{}{suffix}",
            "a".repeat(EmailAddress::MAX_BYTES + 1 - suffix.len())
        );
        assert_eq!(
            EmailAddress::check(&too_long),
            Err(EmailError::TooLong {
                len: EmailAddress::MAX_BYTES + 1,
                max: EmailAddress::MAX_BYTES,
            })
        );
    }

    #[test]
    fn edge_whitespace_other_than_space_is_a_control_character() {
        for c in EDGE_WHITESPACE.into_iter().filter(|&c| c != ' ') {
            assert!(c.is_ascii_control(), "{c:?}");
        }
    }

    #[test]
    fn parses_what_the_rule_accepts_and_prints_it_back() {
        let address: EmailAddress = "ada@example.test".parse().unwrap();
        assert_eq!(address.as_str(), "ada@example.test");
        assert_eq!(address.to_string(), "ada@example.test");
        assert_eq!("".parse::<EmailAddress>(), Err(EmailError::Empty));
    }
}
