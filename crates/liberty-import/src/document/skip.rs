//! Which documents of an export are content, and which are `_.` system
//! documents (Q6): one table, from `@sanity/import` 7.1.1, plus Liberty's
//! projected `_.groups.*`. The first rule whose prefix the `_id` starts
//! with decides.

use liberty_assets::UploadKind;
use liberty_core::{DocumentId, DocumentVariant, RELEASE_DOCUMENT_PREFIX, VARIANT_DOCUMENT_PREFIX};
use liberty_store::SYSTEM_GROUP_ID_PREFIX;

use crate::options::SystemDocuments;

/// What a rule does with the documents it matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemRoute {
    /// A release or variant definition: kept whatever the flag says,
    /// imported through its planner after the content (plan M6-I2).
    Definition,
    /// A `system.group` (`_.groups.*`): Liberty projects these from its
    /// roles and memberships, so the store's bulk writer never stores one
    /// (whatever the flag says) and reports it; recreate them with
    /// `liberty role` and `liberty member`.
    Projected,
    /// Skipped unless `--allow-system-documents`.
    System,
}

/// One row of [`SYSTEM_DOCUMENT_RULES`].
#[derive(Debug, Clone, Copy)]
pub struct SystemDocumentRule {
    /// The `_id` prefix it matches.
    pub prefix: &'static str,
    /// What it does.
    pub route: SystemRoute,
    /// The vendored source line.
    pub source: &'static str,
}

/// The skipped-document rule, evaluated in order.
pub const SYSTEM_DOCUMENT_RULES: &[SystemDocumentRule] = &[
    SystemDocumentRule {
        prefix: RELEASE_DOCUMENT_PREFIX,
        route: SystemRoute::Definition,
        source: "IMP/importBatches.ts:36-38 (RELEASE_ID_PREFIX); IMP/importFromArray.ts:47-55",
    },
    SystemDocumentRule {
        prefix: VARIANT_DOCUMENT_PREFIX,
        route: SystemRoute::Definition,
        source: "IMP/importBatches.ts:36-38 (VARIANT_ID_PREFIX); IMP/importFromArray.ts:47-55",
    },
    SystemDocumentRule {
        prefix: SYSTEM_GROUP_ID_PREFIX,
        route: SystemRoute::Projected,
        source: "liberty-store/src/access/system_groups.rs (read-only projections)",
    },
    SystemDocumentRule {
        prefix: "_.",
        route: SystemRoute::System,
        source: "IMP/importFromArray.ts:47-55 (`!doc._id?.startsWith('_.')`)",
    },
];

/// Where one document goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route<'a> {
    /// Sent to the bulk writer (which keeps projected documents out).
    Content,
    /// Skipped, counted under its id prefix (`_.groups`).
    Skip(&'a str),
    /// A release or variant definition.
    Definition,
}

fn system_rule(id: &str) -> Option<&'static SystemDocumentRule> {
    SYSTEM_DOCUMENT_RULES
        .iter()
        .find(|rule| id.starts_with(rule.prefix))
}

/// The content scope of migration comparisons. Apply system rules to
/// the actual ID, so a draft or version always keeps its variant prefix.
pub(crate) fn is_content(id: &DocumentId, kind: &str) -> bool {
    !(matches!(id.variant(), DocumentVariant::Published) && system_rule(id.base()).is_some())
        && kind != UploadKind::Image.document_type()
        && kind != UploadKind::File.document_type()
}

/// Routes the document with `_id` `id`. `O(rules + id.len())`, no allocation.
pub(crate) fn route(id: &str, system: SystemDocuments) -> Route<'_> {
    let Some(rule) = system_rule(id) else {
        return Route::Content;
    };
    match (rule.route, system) {
        (SystemRoute::Definition, _) => Route::Definition,
        (SystemRoute::Projected, _) | (SystemRoute::System, SystemDocuments::Import) => {
            Route::Content
        }
        (SystemRoute::System, SystemDocuments::Skip) => Route::Skip(prefix_of(id)),
    }
}

/// `_.<first segment>` of a system id: `_.groups.editors` → `_.groups`.
fn prefix_of(id: &str) -> &str {
    let Some(rest) = id.strip_prefix("_.") else {
        return id;
    };
    match rest.find('.') {
        Some(end) => &id[..2 + end],
        None => id,
    }
}

#[cfg(test)]
mod tests {
    use super::{Route, SYSTEM_DOCUMENT_RULES, SystemRoute, route};
    use crate::options::SystemDocuments;

    #[test]
    fn content_comparisons_keep_variants_and_exclude_system_and_asset_documents() {
        let content = |id: &str, kind| super::is_content(&id.parse().unwrap(), kind);
        for id in ["post", "drafts.post", "versions.r1.post", "drafts._.x"] {
            assert!(content(id, "post"));
        }
        for id in [
            "_.groups.editors",
            "_.releases.r1",
            "_.variants.v1",
            "_.internal",
        ] {
            assert!(!content(id, "post"));
        }
        assert!(!content("image", "sanity.imageAsset"));
        assert!(!content("file", "sanity.fileAsset"));
    }

    #[test]
    fn routes_by_the_first_matching_rule() {
        let skip = SystemDocuments::Skip;
        assert_eq!(route("post-1", skip), Route::Content);
        assert_eq!(route("drafts._.x", skip), Route::Content);
        assert_eq!(route("_.retention", skip), Route::Skip("_.retention"));
        assert_eq!(
            route("_.retention", SystemDocuments::Import),
            Route::Content
        );
        assert_eq!(route("_.releases.r1", skip), Route::Definition);
        assert_eq!(
            route("_.variants.v1", SystemDocuments::Import),
            Route::Definition
        );
        let groups = SYSTEM_DOCUMENT_RULES
            .iter()
            .find(|rule| "_.groups.editors".starts_with(rule.prefix));
        assert_eq!(groups.map(|rule| rule.route), Some(SystemRoute::Projected));
        assert!(
            SYSTEM_DOCUMENT_RULES
                .iter()
                .all(|rule| !rule.source.is_empty())
        );
    }
}
