//! The `syncTags` of a query answer (OQ-23; fixture
//! `sync-tags`): absent at API version v1, and from v2021-03-25 at least one
//! `s1:` tag, even for a query that reads no document. The hosted values are
//! opaque, so ours are too: one dataset-wide tag, plus a second one for a
//! perspective that reads drafts. Both are stable per dataset, so a client
//! that stores them can compare them across requests and restarts.

use liberty_core::{ApiVersion, DatasetScope, Perspective, api_version};

/// The first API version whose query answers carry `syncTags`.
const FIRST: ApiVersion = api_version!(2021, 3, 25);

/// The tags `scope`'s answer to a query in `perspective` carries at
/// `version`; `None` when the version's answers have none.
pub(super) fn for_answer(
    version: ApiVersion,
    scope: &DatasetScope,
    perspective: &Perspective,
) -> Option<Vec<String>> {
    if version < FIRST {
        return None;
    }
    let mut tags = vec![published(scope)];
    if matches!(perspective, Perspective::Drafts | Perspective::Stack(_)) {
        tags.push(drafts(scope));
    }
    Some(tags)
}

/// Every perspective reads the published layer.
pub(in crate::routes::data) fn published(scope: &DatasetScope) -> String {
    tag(scope, "dataset")
}

/// The extra tag for draft overlays and opted-in change streams.
pub(in crate::routes::data) fn drafts(scope: &DatasetScope) -> String {
    tag(scope, "drafts")
}

/// `s1:` and the FNV-1a 64-bit hash of `project/dataset/kind` in hex: small,
/// fixed forever (unlike `DefaultHasher`) and not a secret.
fn tag(scope: &DatasetScope, kind: &str) -> String {
    let text = format!("{}/{}/{kind}", scope.project, scope.dataset);
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("s1:{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(project: &str, dataset: &str) -> DatasetScope {
        DatasetScope {
            project: project.parse().unwrap(),
            dataset: dataset.parse().unwrap(),
        }
    }

    #[test]
    fn v1_has_none_and_later_versions_have_at_least_one() {
        let ds = scope("p1", "d1");
        assert_eq!(for_answer(ApiVersion::V1, &ds, &Perspective::Raw), None);
        let before = api_version!(2021, 3, 24);
        assert_eq!(for_answer(before, &ds, &Perspective::Raw), None);
        for version in [FIRST, api_version!(2025, 2, 19), ApiVersion::Experimental] {
            let tags = for_answer(version, &ds, &Perspective::Published).unwrap();
            assert_eq!(tags.len(), 1, "{version}");
            assert!(tags[0].starts_with("s1:"), "{tags:?}");
        }
    }

    #[test]
    fn drafts_add_a_second_tag_and_tags_are_stable_per_dataset() {
        let ds = scope("p1", "d1");
        let published = for_answer(FIRST, &ds, &Perspective::Published).unwrap();
        let drafts = for_answer(FIRST, &ds, &Perspective::Drafts).unwrap();
        assert_eq!(drafts.len(), 2);
        assert_eq!(drafts[0], published[0]);
        assert_ne!(drafts[1], drafts[0]);
        assert_eq!(
            drafts,
            for_answer(FIRST, &ds, &Perspective::Drafts).unwrap()
        );
        let other = for_answer(FIRST, &scope("p1", "d2"), &Perspective::Published).unwrap();
        assert_ne!(other, published);
    }
}
