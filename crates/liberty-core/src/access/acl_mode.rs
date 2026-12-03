//! [`AclMode`]: who may read a dataset without a grant (`aclMode` on the
//! wire, `datasets.acl_mode` in the database). The one home of its
//! spelling: the store decodes it, the wire DTOs carry it, the API parses
//! a request's text with it.

use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// A dataset's access mode.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    Deserialize,
    strum::Display,
    strum::IntoStaticStr,
    strum::VariantArray,
)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
pub enum AclMode {
    /// Anonymous callers read root-path documents.
    Public,
    /// Only authenticated callers read.
    Private,
    /// Only authenticated callers read; per-role grants (M5).
    Custom,
}

impl AclMode {
    /// The wire and database spelling.
    pub fn as_str(self) -> &'static str {
        self.into()
    }
}

/// An `aclMode` other than `public`, `private` or `custom`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown acl mode {0:?}")]
pub struct AclModeError(pub String);

impl FromStr for AclMode {
    type Err = AclModeError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        <Self as strum::VariantArray>::VARIANTS
            .iter()
            .copied()
            .find(|mode| mode.as_str() == text)
            .ok_or_else(|| AclModeError(text.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::AclMode;

    /// `FromStr`, `Display` and serde agree on every spelling.
    #[test]
    fn acl_modes_round_trip_their_spelling() {
        for mode in [AclMode::Public, AclMode::Private, AclMode::Custom] {
            assert_eq!(mode.to_string().parse::<AclMode>(), Ok(mode));
            let json = serde_json::to_string(&mode).unwrap();
            assert_eq!(json, format!("\"{mode}\""));
            assert_eq!(serde_json::from_str::<AclMode>(&json).unwrap(), mode);
        }
        for other in ["open", "Public", ""] {
            assert!(other.parse::<AclMode>().is_err(), "{other}");
            assert!(serde_json::from_str::<AclMode>(&format!("\"{other}\"")).is_err());
        }
    }
}
