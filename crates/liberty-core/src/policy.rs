//! Behaviour that differs by API version: one row per difference in the
//! `policies!` table below, with the versions it applies to and the source
//! that says so. Call sites ask [`Policy::applies`] and never compare
//! [`ApiVersion`]s themselves (structure §7, "policy switch"), so every
//! version-gated behaviour is listed here, once.
//!
//! Choose once, at the edge: a request resolves what it needs from its
//! version (for example the default [`crate::Perspective`], or the GROQ
//! dialect `liberty-groq` derives from [`Policy::LegacyGroq`]) and passes
//! the typed result down; no code path checks the version per document.

use crate::api_version::ApiVersion;

/// The API versions a [`Policy`] applies to: from `from` (inclusive) up
/// to `until` (exclusive); a missing bound is open. Versions order as
/// `v1 < dated (by date) < vX`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VersionRange {
    from: Option<ApiVersion>,
    until: Option<ApiVersion>,
}

impl VersionRange {
    /// `version` and every later one.
    pub const fn since(version: ApiVersion) -> Self {
        Self {
            from: Some(version),
            until: None,
        }
    }

    /// Every version before `version`.
    pub const fn before(version: ApiVersion) -> Self {
        Self {
            from: None,
            until: Some(version),
        }
    }

    /// The first version in the range, if it has a lower bound.
    pub const fn from(self) -> Option<ApiVersion> {
        self.from
    }

    /// The first version after the range, if it has an upper bound.
    pub const fn until(self) -> Option<ApiVersion> {
        self.until
    }

    /// Whether `version` lies in the range. O(1).
    pub fn contains(self, version: ApiVersion) -> bool {
        self.from.is_none_or(|from| version >= from)
            && self.until.is_none_or(|until| version < until)
    }
}

/// Declares [`Policy`] from its rows: `Name: range, source = "…";`.
macro_rules! policies {
    ($( $(#[doc = $doc:literal])* $name:ident: $range:expr, source = $source:literal; )+) => {
        /// A behaviour that differs by API version. One variant per row of
        /// the `policies!` table in `liberty-core/src/policy.rs`.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Policy {
            $( $(#[doc = $doc])* $name, )+
        }

        impl Policy {
            /// Every policy, in table order.
            pub const ALL: &'static [Self] = &[$(Self::$name),+];

            /// The API versions this policy applies to.
            pub const fn versions(self) -> VersionRange {
                match self {
                    $(Self::$name => $range,)+
                }
            }

            /// Where the version boundary comes from, and whether it is
            /// verified.
            pub const fn source(self) -> &'static str {
                match self {
                    $(Self::$name => $source,)+
                }
            }

            /// The policy's name, as written in the table.
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$name => stringify!($name),)+
                }
            }
        }
    };
}

policies! {
    /// A query that names no perspective reads `published`; before this
    /// version it reads `raw`.
    PublishedPerspectiveDefault: VersionRange::since(crate::api_version!(2025, 2, 19)),
        source = "wire-protocol.md §1.5 (Sanity docs, query endpoint)";
    /// Query perspectives exist; before this version the hosted API rejects
    /// perspectives (`"Perspectives are not supported for this version"`,
    /// oracle `query-perspective-list`).
    Perspectives: VersionRange::since(crate::api_version!(2021, 3, 25)),
        source = "oracle `query-perspective-list` (v1 rejects perspectives; v2021-03-25 accepts simple perspectives and rejects complex ones)";
    /// A `perspective` may be a release stack (`rA,rB,drafts`); before
    /// this version a stack is a 400.
    PerspectiveStacks: VersionRange::since(crate::api_version!(2025, 2, 19)),
        source = "wire-protocol.md §1.5 (Sanity docs, query endpoint)";
    /// Release versions exist on the wire: `versions.<release>.<id>` ids,
    /// version and release actions, `includeAllVersions` on `/data/doc`.
    /// Before this version each is a 400.
    ReleaseVersions: VersionRange::since(crate::api_version!(2025, 2, 19)),
        source = "wire-protocol.md §1.5 (Sanity docs, doc and actions endpoints)";
    /// Listen sends only published-document events unless
    /// `includeAllVersions=true`; before this version it ignores the
    /// parameter. This detail is unverified.
    ListenPublishedOnly: VersionRange::since(crate::api_version!(2025, 2, 19)),
        source = "wire-protocol.md §1.5 (Sanity docs, listen endpoint; @sanity/client types.ts)";
    /// `/data/actions` exists; before this version it is a 404.
    ActionsEndpoint: VersionRange::since(crate::api_version!(2024, 5, 23)),
        source = "wire-protocol.md §1.5 (Sanity docs, actions endpoint)";
    /// Content variant definition and document variant actions exist on
    /// `/data/actions`; before this version they are refused.
    VariantActions: VersionRange::since(crate::api_version!(2025, 8, 18)),
        source = "wire-protocol.md §5.5 (Studio e2e, ACTIONS.md)";
    /// GROQ follows the legacy `0.1` specification (groq-test-suite cases
    /// with `version: "0.1"`) instead of GROQ 1.0. `liberty-groq` turns
    /// this into its typed dialect once per query.
    LegacyGroq: VersionRange::before(crate::api_version!(2021, 3, 25)),
        source = "wire-protocol.md §1.5 (owner decision 2026-12-03: v1 is served legacy GROQ; \
                  Sanity docs, API versioning: a date resolves to the latest version released \
                  on or before it, so dates before v2021-03-25 are v1)";
}

impl Policy {
    /// Whether this policy applies to requests made with `version`. O(1).
    pub fn applies(self, version: ApiVersion) -> bool {
        self.versions().contains(version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(text: &str) -> ApiVersion {
        text.parse().unwrap()
    }

    /// The day before a dated `version`; `None` for `v1` (nothing is
    /// before it) and `vX` (no bound in the table is `vX`).
    fn previous(version: ApiVersion) -> Option<ApiVersion> {
        match version {
            ApiVersion::V1 | ApiVersion::Experimental => None,
            ApiVersion::Dated(date) => {
                let day = date
                    .date()
                    .previous_day()
                    .expect("a table date has a day before it");
                let year = u16::try_from(day.year()).expect("a table date has a four-digit year");
                let before = ApiVersion::dated(year, day.month().into(), day.day());
                Some(before.expect("the day before a table date is a version date"))
            }
        }
    }

    #[test]
    fn every_policy_switches_exactly_at_its_bounds() {
        for &policy in Policy::ALL {
            let range = policy.versions();
            if let Some(from) = range.from() {
                assert!(policy.applies(from), "{policy:?} at {from}");
                if let Some(before) = previous(from) {
                    assert!(!policy.applies(before), "{policy:?} at {before}");
                }
            }
            if let Some(until) = range.until() {
                assert!(!policy.applies(until), "{policy:?} at {until}");
                if let Some(last) = previous(until) {
                    assert!(policy.applies(last), "{policy:?} at {last}");
                }
            }
            assert!(!policy.source().is_empty() && !policy.name().is_empty());
        }
    }

    #[test]
    fn published_perspective_is_the_default_from_v2025_02_19() {
        let policy = Policy::PublishedPerspectiveDefault;
        assert!(!policy.applies(ApiVersion::V1));
        assert!(!policy.applies(version("v2025-02-18")));
        assert!(policy.applies(version("v2025-02-19")));
        assert!(policy.applies(ApiVersion::Experimental));
    }

    #[test]
    fn legacy_groq_is_only_for_versions_before_the_first_dated_one() {
        let policy = Policy::LegacyGroq;
        assert!(policy.applies(ApiVersion::V1));
        assert!(!policy.applies(version("v2021-03-25")));
        assert!(!policy.applies(version("v2025-02-19")));
        assert!(!policy.applies(ApiVersion::Experimental));
    }

    #[test]
    fn variant_actions_need_2025_08_18() {
        let policy = Policy::VariantActions;
        assert!(!policy.applies(ApiVersion::V1));
        assert!(!policy.applies(version("v2025-02-19")));
        assert!(!policy.applies(version("v2025-08-17")));
        assert!(policy.applies(version("v2025-08-18")));
        assert!(policy.applies(ApiVersion::Experimental));
    }
}
