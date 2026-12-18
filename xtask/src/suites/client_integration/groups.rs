//! Which features each integration test needs, by test file (a test-level
//! row overrides its file's): its milestone is the latest of theirs
//! (`client_unit/milestone.rs`, the one table). A test without a row is an
//! error when seeding expectations, never a default.

use crate::suites::client_unit::milestone::{Feature, Milestone};

/// `(file under test/integration/, test name or None for every test of the
/// file, the features it needs)`.
const ROWS: &[(&str, Option<&str>, &[Feature])] = &[
    ("abort.integration.test.ts", None, &[Feature::ClientOnly]),
    (
        "agentActions.integration.test.ts",
        None,
        &[Feature::AgentActions],
    ),
    ("datasets.integration.test.ts", None, &[Feature::Datasets]),
    // Each creates its document first.
    (
        "doc.integration.test.ts",
        None,
        &[Feature::Mutate, Feature::Doc],
    ),
    ("listener.integration.test.ts", None, &[Feature::Listen]),
    ("live.integration.test.ts", None, &[Feature::Live]),
    (
        "mediaLibrary.integration.test.ts",
        None,
        &[Feature::MediaLibrary],
    ),
    ("mutations.integration.test.ts", None, &[Feature::Mutate]),
    ("projects.integration.test.ts", None, &[Feature::Projects]),
    (
        "query.integration.test.ts",
        None,
        &[Feature::Mutate, Feature::Query],
    ),
    (
        "query.integration.test.ts",
        Some("fetch() rejects a malformed query with the API error"),
        &[Feature::Query],
    ),
    ("releases.integration.test.ts", None, &[Feature::Releases]),
    (
        "sourceMaps.integration.test.ts",
        None,
        &[Feature::Mutate, Feature::Query],
    ),
    (
        "stega.integration.test.ts",
        None,
        &[Feature::Mutate, Feature::Query],
    ),
    ("users.integration.test.ts", None, &[Feature::Users]),
];

/// The milestone that makes the test `name` of `file` (relative to the
/// checkout) pass.
pub(super) fn milestone(file: &str, name: &str) -> anyhow::Result<Milestone> {
    let base = file.rsplit('/').next().unwrap_or(file);
    let row = ROWS
        .iter()
        .find(|(f, test, _)| *f == base && *test == Some(name))
        .or_else(|| ROWS.iter().find(|(f, test, _)| *f == base && test.is_none()))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no row for {file} > {name} in client_integration/groups.rs; add the features it needs"
            )
        })?;
    row.2
        .iter()
        .map(|feature| feature.milestone())
        .max()
        .ok_or_else(|| anyhow::anyhow!("the row of {file} names no feature"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_row_overrides_its_file_and_the_latest_feature_wins() {
        let file = "test/integration/query.integration.test.ts";
        assert_eq!(milestone(file, "anything").unwrap(), Milestone::Numbered(2));
        assert_eq!(
            milestone(file, "fetch() rejects a malformed query with the API error").unwrap(),
            Milestone::Numbered(1)
        );
        let releases = "test/integration/releases.integration.test.ts";
        assert_eq!(milestone(releases, "x").unwrap(), Milestone::Numbered(5));
        let media = "test/integration/mediaLibrary.integration.test.ts";
        assert_eq!(milestone(media, "x").unwrap(), Milestone::Later);
        let agent = "test/integration/agentActions.integration.test.ts";
        assert_eq!(milestone(agent, "x").unwrap(), Milestone::Later);
    }

    #[test]
    fn a_file_without_a_row_is_an_error() {
        assert!(milestone("test/integration/new.integration.test.ts", "x").is_err());
    }
}
