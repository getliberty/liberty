//! [`Permission`]: a dataset permission a role grants on documents
//! (`permissions[]` of `GET …/acl` and of a role), with its wire name and
//! the one text of a refusal for want of it (oracle `version-discard`:
//! `Insufficient permissions; permission "editHistory" required`). The
//! store's write refusals, the API's history refusal and the grants all
//! name a permission through this type.

use std::fmt;
use std::str::FromStr;

use crate::DocumentId;

/// The text every refusal for a missing permission starts with.
const INSUFFICIENT: &str = "Insufficient permissions; ";

/// A document permission (`permissions[]` on the wire).
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    strum::Display,
    strum::IntoStaticStr,
    strum::VariantArray,
)]
#[strum(serialize_all = "camelCase")]
pub enum Permission {
    /// Read documents.
    Read,
    /// Create documents.
    Create,
    /// Change documents.
    Update,
    /// Read document history.
    History,
    /// Change document history (purge it).
    EditHistory,
}

impl Permission {
    /// Every permission, in the order Sanity lists them.
    pub const ALL: &[Self] = <Self as strum::VariantArray>::VARIANTS;

    /// The wire spelling.
    pub fn as_str(self) -> &'static str {
        self.into()
    }

    /// The refusal for want of this permission, on `document` when one
    /// document's write was refused: `Insufficient permissions; permission
    /// "<name>" required[ on document "<id>"]`.
    pub fn insufficient(self, document: Option<&DocumentId>) -> String {
        let name = self.as_str();
        match document {
            None => insufficient_permissions(format_args!("permission \"{name}\" required")),
            Some(id) => insufficient_permissions(format_args!(
                "permission \"{name}\" required on document \"{id}\""
            )),
        }
    }
}

/// `Insufficient permissions; <detail>`: the one prefix of every refusal
/// for a missing permission (dataset permissions through
/// [`Permission::insufficient`], project permissions with their own
/// detail).
pub fn insufficient_permissions(detail: impl fmt::Display) -> String {
    format!("{INSUFFICIENT}{detail}")
}

/// A permission name no [`Permission`] has.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown permission `{0}`")]
pub struct UnknownPermission(pub String);

impl FromStr for Permission {
    type Err = UnknownPermission;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .iter()
            .copied()
            .find(|permission| permission.as_str() == text)
            .ok_or_else(|| UnknownPermission(text.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_permission_parses_from_its_wire_name() {
        for &permission in Permission::ALL {
            assert_eq!(permission.as_str().parse(), Ok(permission));
            assert_eq!(permission.to_string(), permission.as_str());
        }
        assert_eq!(
            "unknown".parse::<Permission>(),
            Err(UnknownPermission("unknown".to_owned()))
        );
    }

    /// The hosted text (oracle `version-discard`) and its per-document form.
    #[test]
    fn the_refusal_names_the_permission_and_the_document() {
        assert_eq!(
            Permission::EditHistory.insufficient(None),
            "Insufficient permissions; permission \"editHistory\" required"
        );
        let id: DocumentId = "a".parse().unwrap();
        assert_eq!(
            Permission::Update.insufficient(Some(&id)),
            "Insufficient permissions; permission \"update\" required on document \"a\""
        );
    }
}
