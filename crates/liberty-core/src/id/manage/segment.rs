//! Ids that are one opaque text segment: organization, user, robot, webhook,
//! invitation and access request ids (issued by Liberty, opaque to every client), GraphQL
//! API tags (chosen by the user) and key-encryption key ids (named by the
//! operator's key file, never sent to a client). One grammar for all of
//! them: 1 to 64 of
//! `A-Z a-z 0-9 _ -`.
//!
//! unverified: settle with fixture `mgmt-id-shapes` (Sanity's own ids may be
//! narrower; clients treat them as opaque, and this grammar accepts every
//! Sanity-shaped id).

use std::fmt;

use crate::id::segment_char::is_segment_char;

/// The longest segment id.
pub(crate) const MAX_LEN: usize = 64;

/// Which segment id a value or an error is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SegmentIdKind {
    /// [`OrganizationId`].
    Organization,
    /// [`UserId`].
    User,
    /// [`RobotId`].
    Robot,
    /// [`WebhookId`].
    Webhook,
    /// [`InviteId`].
    Invite,
    /// [`AccessRequestId`].
    AccessRequest,
    /// [`GraphqlTag`].
    GraphqlTag,
    /// [`KeyId`].
    Key,
}

impl fmt::Display for SegmentIdKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Organization => "organization id",
            Self::User => "user id",
            Self::Robot => "robot id",
            Self::Webhook => "webhook id",
            Self::Invite => "invite id",
            Self::AccessRequest => "access request id",
            Self::GraphqlTag => "graphql tag",
            Self::Key => "key id",
        })
    }
}

/// Why a string is not a valid segment id.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SegmentIdError {
    /// The id is the empty string.
    #[error("{kind} must not be empty")]
    Empty {
        /// The id kind.
        kind: SegmentIdKind,
    },
    /// The id is longer than 64 characters.
    #[error("{kind} must be at most {MAX_LEN} characters")]
    TooLong {
        /// The id kind.
        kind: SegmentIdKind,
    },
    /// The id contains something other than letters, digits, `_` and `-`.
    #[error("{kind} may only contain letters, digits, `_` and `-`, found {found:?}")]
    InvalidCharacter {
        /// The id kind.
        kind: SegmentIdKind,
        /// The first character outside the alphabet.
        found: char,
    },
}

fn validate(kind: SegmentIdKind, id: &str) -> Result<(), SegmentIdError> {
    if id.is_empty() {
        return Err(SegmentIdError::Empty { kind });
    }
    if id.len() > MAX_LEN {
        return Err(SegmentIdError::TooLong { kind });
    }
    match id.chars().find(|c| !is_segment_char(*c)) {
        Some(found) => Err(SegmentIdError::InvalidCharacter { kind, found }),
        None => Ok(()),
    }
}

/// Declares a segment id newtype `$name` of kind `$kind`, validated by the
/// generated function `$check`.
macro_rules! segment_id {
    ($(#[$doc:meta])* $name:ident, $kind:ident, $check:ident) => {
        fn $check(id: &str) -> Result<(), SegmentIdError> {
            validate(SegmentIdKind::$kind, id)
        }

        $(#[$doc])*
        #[nutype::nutype(
            validate(with = $check, error = SegmentIdError),
            derive(
                Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, AsRef, Borrow, Display,
                FromStr, TryFrom, Serialize, Deserialize
            )
        )]
        pub struct $name(String);

        impl $name {
            /// The id as text.
            pub fn as_str(&self) -> &str {
                self.as_ref()
            }
        }
    };
}

segment_id!(
    /// An organization: the tenant that owns projects.
    OrganizationId,
    Organization,
    validate_organization
);
segment_id!(
    /// A user: a person who logs in (`/users/me` `id`).
    UserId,
    User,
    validate_user
);
segment_id!(
    /// A robot: the principal behind an API token.
    RobotId,
    Robot,
    validate_robot
);
segment_id!(
    /// A webhook of a project.
    WebhookId,
    Webhook,
    validate_webhook
);
segment_id!(
    /// An invitation to a project.
    InviteId,
    Invite,
    validate_invite
);
segment_id!(
    /// A user's request for access to a project, or for another role in it
    /// (Studio's "request access" and "ask to edit").
    AccessRequestId,
    AccessRequest,
    validate_access_request
);
segment_id!(
    /// The tag of a deployed GraphQL API (`/graphql/<dataset>/<tag>`; the
    /// CLI's default tag is `default`).
    GraphqlTag,
    GraphqlTag,
    validate_graphql_tag
);
segment_id!(
    /// A key-encryption key: names the key that wraps a sealed secret's data
    /// key (`key_registry.key_id`). Not secret.
    KeyId,
    Key,
    validate_key
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_letters_digits_underscore_and_dash() {
        let longest = "a".repeat(MAX_LEN);
        for id in ["oKe2s3fG4", "a", "my_hook-1", longest.as_str()] {
            assert_eq!(id.parse::<OrganizationId>().unwrap().as_str(), id);
        }
    }

    #[test]
    fn errors_name_the_id_kind_and_the_fault() {
        assert_eq!(
            "".parse::<RobotId>(),
            Err(SegmentIdError::Empty {
                kind: SegmentIdKind::Robot
            })
        );
        assert_eq!(
            "a".repeat(MAX_LEN + 1).parse::<WebhookId>(),
            Err(SegmentIdError::TooLong {
                kind: SegmentIdKind::Webhook
            })
        );
        assert_eq!(
            "a.b".parse::<GraphqlTag>().unwrap_err().to_string(),
            "graphql tag may only contain letters, digits, `_` and `-`, found '.'"
        );
    }

    #[test]
    fn serde_is_a_validated_string() {
        let id: InviteId = serde_json::from_str("\"inv_1\"").unwrap();
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"inv_1\"");
        assert!(serde_json::from_str::<InviteId>("\"a/b\"").is_err());
    }
}
