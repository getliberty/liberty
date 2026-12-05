//! Property tests for the content release state machine.

use std::collections::BTreeMap;

use liberty_core::{ReleaseId, ReleaseState};
use liberty_mutate::{
    Document, Mutation, ReleaseAction, ReleasePlan, ReleaseView, StoredDocument, plan_release,
};
use proptest::prelude::*;
use serde_json::{Value as JsonValue, json};

use crate::fixtures;
use crate::transaction::memory::{Memory, Sequence, Settings, now, plan_with, txn};

#[derive(Debug, Clone)]
struct VersionSpec {
    base_id: String,
    title: String,
    unpublish: bool,
    has_published: bool,
}

fn version_spec(index: usize) -> impl Strategy<Value = VersionSpec> {
    ("[a-z]{1,8}", any::<bool>(), any::<bool>()).prop_map(
        move |(title, unpublish, has_published)| VersionSpec {
            base_id: format!("doc-{index}"),
            title,
            unpublish,
            has_published,
        },
    )
}

fn version_specs() -> impl Strategy<Value = Vec<VersionSpec>> {
    (0usize..=6).prop_flat_map(|len| (0..len).map(version_spec).collect::<Vec<_>>())
}

/// Applies `plan` and maintains `last_live` with `HistoryPoint::LastRevision`
/// semantics: every live write updates a document's last non-deleted body, and
/// a delete retains the document's last live body prior to deletion.
fn apply_plan(
    memory: &mut Memory,
    last_live: &mut BTreeMap<String, JsonValue>,
    plan: &ReleasePlan,
    txn_name: &str,
) {
    let tx = txn(txn_name);
    let mut seq = Sequence::default();
    let txn_plan = plan_with(&plan.mutations, memory, &tx, Settings::default(), &mut seq).unwrap();
    for write in txn_plan.writes() {
        let key = write.id.to_string();
        match write.after {
            Some(body) => {
                last_live.insert(key, fixtures::json(body));
            }
            None => {
                if let Some(before) = write.before {
                    last_live.insert(key, fixtures::json(&before.body));
                }
            }
        }
    }
    memory.commit(&txn_plan, &tx);
}

fn strip_system_stamps(mut doc: JsonValue) -> JsonValue {
    if let Some(obj) = doc.as_object_mut() {
        obj.remove("_rev");
        obj.remove("_updatedAt");
        obj.remove("_createdAt");
    }
    doc
}

fn release_view<'a>(
    memory: &'a Memory,
    release: &ReleaseId,
) -> (
    Option<&'a StoredDocument>,
    Vec<StoredDocument>,
    Vec<StoredDocument>,
) {
    let rel_key = format!("_.releases.{release}");
    let prefix = format!("versions.{release}.");
    let rel_doc = memory.docs.get(&rel_key);
    let versions: Vec<StoredDocument> = memory
        .docs
        .iter()
        .filter(|(k, _)| k.starts_with(&prefix))
        .map(|(_, v)| v.clone())
        .collect();
    let published: Vec<StoredDocument> = versions
        .iter()
        .filter_map(|v| {
            let id = v.body.get("_id")?.as_str()?;
            let base = id.strip_prefix(&prefix)?;
            memory.docs.get(base).cloned()
        })
        .collect();
    (rel_doc, versions, published)
}

proptest! {
    /// Archiving a release deletes its versions and records `finalDocumentStates`;
    /// unarchiving requests those exact version ids so resolving each via
    /// `HistoryPoint::LastRevision` (last non-deleted body) round-trips every
    /// version's content, and a subsequent publish matches publishing directly.
    #[test]
    fn publish_then_history_unarchive_round_trips_versions(specs in version_specs()) {
        let release: ReleaseId = "rProp".parse().unwrap();
        let mut initial_docs = vec![json!({
            "_id": "_.releases.rProp",
            "_type": "system.release",
            "name": "rProp",
            "state": "active",
            "metadata": {"releaseType": "undecided"}
        })];
        for spec in &specs {
            if spec.has_published {
                initial_docs.push(json!({
                    "_id": spec.base_id,
                    "_type": "post",
                    "title": format!("pub-{}", spec.base_id),
                }));
            }
            let mut ver = json!({
                "_id": format!("versions.rProp.{}", spec.base_id),
                "_type": "post",
                "title": spec.title,
            });
            if spec.unpublish {
                ver["_system"] = json!({"delete": true});
            }
            initial_docs.push(ver);
        }

        // Branch A: publish directly from the active release.
        let mut direct_mem = Memory::with(&initial_docs);
        let mut direct_last_live = direct_mem.json();
        let (rel, versions, published) = release_view(&direct_mem, &release);
        let direct_plan = plan_release(
            &ReleaseAction::Publish {
                release: release.clone(),
                if_revision: None,
            },
            ReleaseView {
                release: rel,
                versions: &versions,
                published: &published,
            },
            now(),
        )
        .unwrap();
        apply_plan(&mut direct_mem, &mut direct_last_live, &direct_plan, "tx-pub-direct");

        // Branch B: archive -> restore via `lastRevision` for `needs_history` -> unarchive -> publish.
        let mut roundtrip_mem = Memory::with(&initial_docs);
        let mut last_live = roundtrip_mem.json();
        let pre_archive_versions: BTreeMap<String, JsonValue> = roundtrip_mem
            .json()
            .into_iter()
            .filter(|(k, _)| k.starts_with("versions.rProp."))
            .map(|(k, v)| (k, strip_system_stamps(v)))
            .collect();

        // 1. Archive
        let (rel, versions, published) = release_view(&roundtrip_mem, &release);
        let archive_plan = plan_release(
            &ReleaseAction::Archive {
                release: release.clone(),
                if_revision: None,
            },
            ReleaseView {
                release: rel,
                versions: &versions,
                published: &published,
            },
            now(),
        )
        .unwrap();
        prop_assert_eq!(archive_plan.state, ReleaseState::Archived);
        apply_plan(&mut roundtrip_mem, &mut last_live, &archive_plan, "tx-archive");

        // Every version was deleted by archive.
        for key in pre_archive_versions.keys() {
            prop_assert!(!roundtrip_mem.docs.contains_key(key));
        }

        // 2. Unarchive: restore each id in `needs_history` from its `lastRevision` body.
        let (rel, versions, published) = release_view(&roundtrip_mem, &release);
        prop_assert!(versions.is_empty());
        let unarchive_plan = plan_release(
            &ReleaseAction::Unarchive {
                release: release.clone(),
                if_revision: None,
            },
            ReleaseView {
                release: rel,
                versions: &versions,
                published: &published,
            },
            now(),
        )
        .unwrap();
        prop_assert_eq!(unarchive_plan.state, ReleaseState::Active);
        prop_assert_eq!(unarchive_plan.needs_history.len(), specs.len());

        let mut restore_mutations = Vec::with_capacity(
            unarchive_plan.needs_history.len() + unarchive_plan.mutations.len(),
        );
        for doc_id in &unarchive_plan.needs_history {
            let key = doc_id.to_string();
            let restored = last_live.get(&key);
            prop_assert!(restored.is_some(), "missing lastRevision for {key}");
            let doc = Document::new(fixtures::doc(restored.unwrap())).unwrap();
            restore_mutations.push(Mutation::CreateOrReplace(doc));
        }
        restore_mutations.extend(unarchive_plan.mutations.clone());
        let restored_plan = ReleasePlan {
            mutations: restore_mutations,
            ..unarchive_plan
        };
        apply_plan(&mut roundtrip_mem, &mut last_live, &restored_plan, "tx-unarchive");

        // Restored versions match the pre-archive versions exactly!
        let post_unarchive_versions: BTreeMap<String, JsonValue> = roundtrip_mem
            .json()
            .into_iter()
            .filter(|(k, _)| k.starts_with("versions.rProp."))
            .map(|(k, v)| (k, strip_system_stamps(v)))
            .collect();
        prop_assert_eq!(post_unarchive_versions, pre_archive_versions);

        // 3. Publish the unarchived release and verify published docs match direct publish!
        let (rel, versions, published) = release_view(&roundtrip_mem, &release);
        let after_plan = plan_release(
            &ReleaseAction::Publish {
                release: release.clone(),
                if_revision: None,
            },
            ReleaseView {
                release: rel,
                versions: &versions,
                published: &published,
            },
            now(),
        )
        .unwrap();
        apply_plan(&mut roundtrip_mem, &mut last_live, &after_plan, "tx-pub-after");

        let direct_published: BTreeMap<String, JsonValue> = direct_mem
            .json()
            .into_iter()
            .map(|(k, v)| (k, strip_system_stamps(v)))
            .collect();
        let roundtrip_published: BTreeMap<String, JsonValue> = roundtrip_mem
            .json()
            .into_iter()
            .map(|(k, v)| (k, strip_system_stamps(v)))
            .collect();
        prop_assert_eq!(roundtrip_published, direct_published);
    }
}
