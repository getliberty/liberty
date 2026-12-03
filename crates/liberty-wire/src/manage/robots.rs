//! Robots (API tokens) as the Sanity CLI sends and reads them over the
//! Access API (`@sanity/cli` `services/tokens.ts`,
//! API `v2025-07-11`, global host): `tokens create` posts a
//! [`CreateRobotRequest`] and prints the [`RobotWithToken`] answer;
//! `tokens list` pages [`Robot`]s ([`Page`], `?nextCursor=` until `null`)
//! and keeps those not managed by an organization; `tokens delete` reads
//! only the status; `tokens rotate` reads a [`RobotWithToken`]; `tokens
//! create --role` pages [`AccessRole`]s and keeps those with
//! `appliesToRobots`.

use std::num::NonZeroU8;

use serde::{Deserialize, Serialize};

use crate::ParamError;
use crate::data::param::scalar::UnknownNames;

/// The resource a membership or a manager is (`"project"`; organization
/// robots are not served).
pub const PROJECT: &str = "project";

/// `POST /access/project/<p>/robots`: the label, one project membership and
/// an optional expiry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRobotRequest {
    /// The label (trimmed by the CLI already).
    pub label: String,
    /// The robot's memberships: the CLI sends exactly one, on the URL's
    /// project, for a project token.
    pub memberships: Vec<MembershipRequest>,
    /// When the token stops working (ISO 8601 from `Date.toISOString`);
    /// never when absent.
    #[serde(default)]
    pub expires_at: Option<String>,
}

/// One requested membership.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MembershipRequest {
    /// The project (or organization) id.
    pub resource_id: String,
    /// `project` or `organization`.
    pub resource_type: String,
    /// The role names held there.
    pub role_names: Vec<String>,
}

/// A robot as listed and created (`Robot` in the CLI's
/// `actions/tokens/types.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Robot {
    /// Its id.
    pub id: String,
    /// Its label.
    pub label: String,
    /// When it was created, RFC 3339 in UTC.
    pub created_at: String,
    /// Its memberships: one, on its project.
    pub memberships: Vec<Membership>,
    /// When its token stops working; `null`: never.
    pub expires_at: Option<String>,
    /// What manages it: its project.
    pub managed_by: Resource,
}

/// A robot's roles on one resource.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Membership {
    /// `project`.
    pub resource_type: String,
    /// The project id.
    pub resource_id: String,
    /// The role names held there.
    pub role_names: Vec<String>,
    /// When the robot last used its token there; `null`: never (or not
    /// flushed yet). unverified: settle with fixture `mgmt-robot-answers`.
    pub last_seen_at: Option<String>,
}

/// A resource by type and id (`managedBy`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resource {
    /// `project`.
    pub resource_type: String,
    /// The project id.
    pub resource_id: String,
}

/// The `201` of a create and the `200` of a rotate: the robot and its
/// token, shown this once. `Debug` never prints the token.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct RobotWithToken {
    /// The robot.
    #[serde(flatten)]
    pub robot: Robot,
    /// Its token.
    pub token: String,
}

/// The robot, and the token redacted.
impl std::fmt::Debug for RobotWithToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RobotWithToken")
            .field("robot", &self.robot)
            .field("token", &liberty_core::REDACTED)
            .finish()
    }
}

/// A role as `GET /access/project/<p>/roles` lists it (`AccessRole`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessRole {
    /// Its stable name.
    pub name: String,
    /// Its title.
    pub title: String,
    /// Its description. unverified: Sanity's texts are unrecorded; settle
    /// with fixture `mgmt-builtin-roles`.
    pub description: String,
    /// Always `false`: built-in roles only.
    pub is_custom: bool,
    /// `project`.
    pub resource_type: String,
    /// The project id.
    pub resource_id: String,
    /// Whether people may hold it.
    pub applies_to_users: bool,
    /// Whether robots may hold it.
    pub applies_to_robots: bool,
}

/// One page of an Access API list: the CLI asks again with
/// `?nextCursor=<c>` until it is `null`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    /// The page's items.
    pub data: Vec<T>,
    /// Where the next page starts; `null` on the last.
    pub next_cursor: Option<String>,
}

/// The query of the Access API's robot and role routes: the page cursor
/// and size of a list, the flags the CLI may add (ignored: Liberty sends
/// no notification and serves no organization robots) and the request tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessQuery {
    /// `nextCursor`: where the page starts (the previous page's last id).
    pub next_cursor: Option<String>,
    /// `limit`: the page size, 1 to 255; [`Self::DEFAULT_LIMIT`] when
    /// absent.
    pub limit: NonZeroU8,
}

impl AccessQuery {
    /// The page size when none is asked: the Access API's documented
    /// default (`D:access-api`).
    pub const DEFAULT_LIMIT: NonZeroU8 = NonZeroU8::new(100).unwrap();

    /// Reads the decoded query pairs.
    pub fn parse(pairs: Vec<(String, String)>) -> Result<Self, ParamError> {
        let mut query = Self {
            next_cursor: None,
            limit: Self::DEFAULT_LIMIT,
        };
        let mut unknown = UnknownNames::default();
        for (name, value) in pairs {
            match name.as_str() {
                "nextCursor" if value.is_empty() => {
                    return Err(ParamError::MissingValue { name: "nextCursor" });
                }
                "nextCursor" => query.next_cursor = Some(value),
                "limit" => query.limit = limit(&value)?,
                "tag" | "sendNotification" | "includeChildren" => {}
                _ => unknown.push(name),
            }
        }
        unknown.refuse()?;
        Ok(query)
    }
}

/// A page size of 1 to 255.
fn limit(value: &str) -> Result<NonZeroU8, ParamError> {
    let number: u64 =
        value
            .parse()
            .map_err(|error: std::num::ParseIntError| ParamError::Invalid {
                name: "limit",
                value: value.to_owned(),
                reason: error.to_string(),
            })?;
    match u8::try_from(number).map(NonZeroU8::new) {
        Ok(Some(limit)) => Ok(limit),
        // Zero, or above 255: both outside the range.
        Ok(None) | Err(_) => Err(ParamError::OutOfRange {
            name: "limit",
            min: 1,
            max: usize::from(u8::MAX),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(query: &[(&str, &str)]) -> Vec<(String, String)> {
        query
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn the_query_reads_the_cursor_and_size_and_ignores_the_clis_flags() {
        let query = AccessQuery::parse(pairs(&[
            ("nextCursor", "r1"),
            ("limit", "7"),
            ("sendNotification", "false"),
            ("tag", "sanity.cli"),
        ]))
        .unwrap();
        assert_eq!(query.next_cursor.as_deref(), Some("r1"));
        assert_eq!(query.limit.get(), 7);
        let defaulted = AccessQuery::parse(Vec::new()).unwrap();
        assert_eq!((defaulted.next_cursor, defaulted.limit.get()), (None, 100));
        for bad in ["0", "256"] {
            assert!(matches!(
                AccessQuery::parse(pairs(&[("limit", bad)])),
                Err(ParamError::OutOfRange { name: "limit", .. })
            ));
        }
        assert!(matches!(
            AccessQuery::parse(pairs(&[("limit", "x")])),
            Err(ParamError::Invalid { name: "limit", .. })
        ));
        assert!(matches!(
            AccessQuery::parse(pairs(&[("other", "1")])),
            Err(ParamError::Unknown(names)) if names == ["other"]
        ));
    }

    #[test]
    fn a_robot_with_its_token_never_prints_the_token() {
        let robot = Robot {
            id: "r1".to_owned(),
            label: "ci".to_owned(),
            created_at: "2026-01-01T00:00:00Z".to_owned(),
            memberships: Vec::new(),
            expires_at: None,
            managed_by: Resource {
                resource_type: PROJECT.to_owned(),
                resource_id: "p1".to_owned(),
            },
        };
        let shown = format!(
            "{:?}",
            RobotWithToken {
                robot,
                token: "sk-the-secret-token".to_owned(),
            }
        );
        assert!(!shown.contains("sk-the-secret-token"), "{shown}");
        assert!(
            shown.contains("<redacted>") && shown.contains("r1"),
            "{shown}"
        );
    }
}
