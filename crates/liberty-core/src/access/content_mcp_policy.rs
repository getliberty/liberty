//! [`ContentMcpPolicy`]: per-project ceiling for Content MCP tools
//! (`projects.content_mcp_policy`, `liberty_content_policy` OAuth claim,
//! `project.content_policy.set`). Ordered from least to most permissive:
//! `Read < Drafts < Publish`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// The maximum level of Content MCP tools a project allows MCP agents to run.
///
/// The level is a ceiling, never a grant: every call still enforces the
/// caller's direct project membership and document grants.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum ContentMcpPolicy {
    /// Read-only content tools (`groq.query`, `document.get`, schema reads).
    Read,
    /// Default: reads plus creating/editing drafts and release versions,
    /// creating/editing releases, and discarding own-only drafts/versions.
    #[default]
    Drafts,
    /// Full content authority: drafts plus publishing, unpublishing,
    /// deleting documents and releases, scheduling/running/archiving releases,
    /// and discarding any draft/version.
    Publish,
}

impl ContentMcpPolicy {
    /// Every level, from least to most permissive.
    pub const ALL: [Self; 3] = [Self::Read, Self::Drafts, Self::Publish];

    /// The wire, CLI, OAuth claim and database spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Drafts => "drafts",
            Self::Publish => "publish",
        }
    }

    /// Whether this ceiling admits an operation that requires `required`.
    pub const fn allows(self, required: Self) -> bool {
        (self as u8) >= (required as u8)
    }
}

impl fmt::Display for ContentMcpPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A Content MCP policy other than `read`, `drafts` or `publish`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown content MCP policy {0:?}; expected `read`, `drafts`, or `publish`")]
pub struct ContentMcpPolicyError(pub String);

impl FromStr for ContentMcpPolicy {
    type Err = ContentMcpPolicyError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|policy| policy.as_str() == text)
            .ok_or_else(|| ContentMcpPolicyError(text.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::ContentMcpPolicy;

    #[test]
    fn content_mcp_policy_round_trips_and_orders_strictly() {
        assert_eq!(ContentMcpPolicy::default(), ContentMcpPolicy::Drafts);
        assert!(ContentMcpPolicy::Read < ContentMcpPolicy::Drafts);
        assert!(ContentMcpPolicy::Drafts < ContentMcpPolicy::Publish);
        assert_eq!(
            ContentMcpPolicy::Publish.min(ContentMcpPolicy::Drafts),
            ContentMcpPolicy::Drafts
        );
        assert!(ContentMcpPolicy::Read.allows(ContentMcpPolicy::Read));
        assert!(!ContentMcpPolicy::Read.allows(ContentMcpPolicy::Drafts));
        assert!(ContentMcpPolicy::Drafts.allows(ContentMcpPolicy::Read));
        assert!(ContentMcpPolicy::Drafts.allows(ContentMcpPolicy::Drafts));
        assert!(!ContentMcpPolicy::Drafts.allows(ContentMcpPolicy::Publish));
        assert!(ContentMcpPolicy::Publish.allows(ContentMcpPolicy::Publish));

        for policy in ContentMcpPolicy::ALL {
            assert_eq!(policy.to_string().parse::<ContentMcpPolicy>(), Ok(policy));
            let json = serde_json::to_string(&policy).unwrap();
            assert_eq!(json, format!("\"{policy}\""));
            assert_eq!(
                serde_json::from_str::<ContentMcpPolicy>(&json).unwrap(),
                policy
            );
        }
        for other in ["write", "admin", "Read", ""] {
            assert!(other.parse::<ContentMcpPolicy>().is_err(), "{other}");
            assert!(serde_json::from_str::<ContentMcpPolicy>(&format!("\"{other}\"")).is_err());
        }
    }
}
