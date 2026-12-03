//! Content digests in lowercase hex: [`Sha1Hex`] (wire ids) and
//! [`Sha256Hex`] (blob storage keys).

use std::fmt;
use std::str::FromStr;

use super::AssetIdError;

macro_rules! hex_digest {
    ($(#[$doc:meta])* $name:ident, $len:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub struct $name([u8; $len]);

        impl $name {
            /// The digest of these bytes.
            pub const fn from_bytes(bytes: [u8; $len]) -> Self {
                Self(bytes)
            }

            /// The digest's bytes.
            pub const fn as_bytes(&self) -> &[u8; $len] {
                &self.0
            }
        }

        impl FromStr for $name {
            type Err = AssetIdError;

            /// Parses lowercase hex; uppercase is refused, so one digest has one spelling.
            fn from_str(text: &str) -> Result<Self, Self::Err> {
                decode_hex(text).map(Self).ok_or_else(|| AssetIdError::NotHexDigest {
                    input: text.to_owned(),
                    digits: 2 * $len,
                })
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
            }
        }
    };
}

hex_digest!(
    /// The SHA-1 digest of an asset's bytes: its wire id (`assetId`,
    /// `sha1hash`), written as 40 lowercase hex digits.
    Sha1Hex,
    20
);

hex_digest!(
    /// The SHA-256 digest of a blob's bytes: its storage key, written as 64
    /// lowercase hex digits.
    Sha256Hex,
    32
);

/// `N` bytes from exactly `2 N` lowercase hex digits. O(N), no allocation.
pub(super) fn decode_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let digits = text.as_bytes();
    if digits.len() != 2 * N {
        return None;
    }
    let (pairs, _) = digits.as_chunks::<2>();
    let mut bytes = [0; N];
    for (byte, [high, low]) in bytes.iter_mut().zip(pairs) {
        *byte = (nibble(*high)? << 4) | nibble(*low)?;
    }
    Some(bytes)
}

fn nibble(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}
