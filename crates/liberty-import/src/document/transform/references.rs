//! `@sanity/import` 7.1.1 reference clean-up rules as one typed table
//! (`IMP/references.ts:58-96`).

use liberty_core::{AssetFamily, AssetId};
use liberty_value::{Object, Str, Value};

use super::options::{TransformOptions, TransformReport};
use super::pointer::NodeOutcome;

/// One reference clean-up rule matching `@sanity/import` 7.1.1
/// (`IMP/references.ts:58-96`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReferenceRule {
    /// Machine-readable rule identifier.
    pub kind: ReferenceRuleKind,
    /// Exact vendored source and research-doc citation.
    pub source: &'static str,
}

/// Kind of reference clean-up rule in [`REFERENCE_CLEANUP_RULES`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceRuleKind {
    /// Leave `_ref` objects under top-level `_system` untouched.
    SkipSystemSubtree,
    /// Delete `_ref` objects carrying `_dataset` when `--skip-cross-dataset-references` is set.
    DropCrossDatasetReference,
    /// Insert `_type: "reference"` when `_ref` is present without `_type`.
    EnsureReferenceType,
    /// Rewrite `_projectId` on references to the target project id.
    RewriteProjectId,
}

/// The single source-of-truth table of `@sanity/import` reference clean-up
/// rules, evaluated in order on every object holding `_ref`.
pub const REFERENCE_CLEANUP_RULES: &[ReferenceRule] = &[
    ReferenceRule {
        kind: ReferenceRuleKind::SkipSystemSubtree,
        source: "IMP/references.ts:64-68",
    },
    ReferenceRule {
        kind: ReferenceRuleKind::DropCrossDatasetReference,
        source: "IMP/references.ts:71-81",
    },
    ReferenceRule {
        kind: ReferenceRuleKind::EnsureReferenceType,
        source: "IMP/references.ts:84-86",
    },
    ReferenceRule {
        kind: ReferenceRuleKind::RewriteProjectId,
        source: "IMP/references.ts:89-92",
    },
];

/// Applies [`REFERENCE_CLEANUP_RULES`] to an object known to hold `_ref`,
/// copying only on edits. Native rehashing additionally parses candidate
/// asset ids in O(id bytes) with one expected O(1) map lookup.
pub(super) fn apply_reference_rules(
    obj: &Object,
    in_system: bool,
    options: &TransformOptions<'_>,
    report: &mut TransformReport,
) -> NodeOutcome {
    let mut edited: Option<Object> = None;
    if !in_system
        && !options.skip_cross_dataset_references
        && let Some(dataset) = obj.get("_dataset").and_then(Value::as_str)
    {
        report.cross_datasets.push(dataset.to_owned());
    }
    for rule in REFERENCE_CLEANUP_RULES {
        let current = edited.as_ref().unwrap_or(obj);
        match rule.kind {
            ReferenceRuleKind::SkipSystemSubtree if in_system => {
                return NodeOutcome::Unchanged;
            }
            ReferenceRuleKind::DropCrossDatasetReference
                if options.skip_cross_dataset_references && current.get("_dataset").is_some() =>
            {
                report.dropped_cross_dataset_references =
                    report.dropped_cross_dataset_references.saturating_add(1);
                return NodeOutcome::Drop;
            }
            ReferenceRuleKind::EnsureReferenceType if current.get("_type").is_none() => {
                let target_obj = edited.get_or_insert_with(|| obj.clone());
                target_obj.insert(Str::from("_type"), Value::from("reference"));
            }
            ReferenceRuleKind::RewriteProjectId => {
                if let Some(target) = options.target_project_id
                    && let Some(existing) = current.get("_projectId")
                    && existing.as_str() != Some(target.as_str())
                {
                    let target_obj = edited.get_or_insert_with(|| obj.clone());
                    target_obj.insert(Str::from("_projectId"), Value::from(target.as_str()));
                }
            }
            ReferenceRuleKind::SkipSystemSubtree
            | ReferenceRuleKind::DropCrossDatasetReference
            | ReferenceRuleKind::EnsureReferenceType => {}
        }
    }
    if let Some(target) = rehashed_reference(obj, options) {
        let target_obj = edited.get_or_insert_with(|| obj.clone());
        target_obj.insert(Str::from("_ref"), Value::from(target.to_string()));
    }
    match edited {
        Some(updated) => {
            report.cleaned_references = report.cleaned_references.saturating_add(1);
            NodeOutcome::Replace(Value::Object(updated))
        }
        None => NodeOutcome::Unchanged,
    }
}

/// Native Q5 also applies to ordinary local references that the exporter
/// leaves as-is outside `asset._ref`. Never follow a second mapping.
fn rehashed_reference<'a>(obj: &Object, options: &TransformOptions<'a>) -> Option<&'a AssetId> {
    let map = options.rehashed_assets?;
    if map.is_empty() || obj.get("_dataset").is_some() || obj.get("_projectId").is_some() {
        return None;
    }
    let text = obj.get("_ref")?.as_str()?;
    let (prefix, _) = text.split_once('-')?;
    if prefix != AssetFamily::Image.prefix() && prefix != AssetFamily::File.prefix() {
        return None;
    }
    // Ordinary document ids may share a prefix or resemble a noncanonical
    // asset id (e.g. zero-padded dimensions). Only exact id matches qualify.
    let Ok(id) = text.parse::<AssetId>() else {
        return None;
    };
    let target = map.get(&id)?;
    (text == id.to_string()).then_some(target)
}
