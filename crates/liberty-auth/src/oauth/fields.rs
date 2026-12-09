//! Strict field presence and redacted JOSE input errors.

use super::{KeySetError, TokenDenied};

// Input error chains can contain untrusted JSON. Give operators a configuration
// category, but expose a single invalid-token response to bearer callers.
macro_rules! redacted_input {
    ($source:ty => $configuration:ident) => {
        impl From<$source> for KeySetError {
            fn from(_: $source) -> Self {
                Self::$configuration
            }
        }

        impl From<$source> for TokenDenied {
            fn from(_: $source) -> Self {
                Self::InvalidToken
            }
        }
    };
}

redacted_input!(base64::DecodeError => Invalid);
redacted_input!(jsonwebtoken::errors::Error => Invalid);
redacted_input!(serde_json::Error => Malformed);
redacted_input!(liberty_store::IdentityError => Policy);

/// An optional member, if present, must still have its declared type. Serde's
/// default Option decoder would turn an explicit JSON null into an omission.
pub(super) fn optional<'de, T: serde::Deserialize<'de>, D: serde::Deserializer<'de>>(
    value: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(value).map(Some)
}

/// Reject even null for fields whose semantics we cannot implement.
pub(super) fn unsupported<'de, D: serde::Deserializer<'de>>(_: D) -> Result<(), D::Error> {
    Err(serde::de::Error::custom(
        "unsupported token binding or extension",
    ))
}
