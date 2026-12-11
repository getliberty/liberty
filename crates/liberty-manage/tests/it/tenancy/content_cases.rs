//! Tenancy cases for the Content MCP read and write commands.
//! Every content command targets a project; document grants and dataset
//! isolation are enforced on the API snapshot and commit path.

use liberty_core::{DocumentId, ReleaseId};
use liberty_manage::{Command as _, content};
use serde_json::Map;

use super::cases::{Case, tenant};

fn doc(id: &str) -> DocumentId {
    id.parse().unwrap()
}

fn release() -> ReleaseId {
    "r1".parse().unwrap()
}

pub(super) fn cases() -> Vec<Case> {
    vec![
        tenant("document.get", |p| {
            content::Get {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                id: doc("post"),
            }
            .target()
        }),
        tenant("groq.query", |p| {
            content::Query {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                query: "*".into(),
                perspective: None,
                params: Map::new(),
            }
            .target()
        }),
        tenant("groq.explain", |p| {
            content::Explain {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                query: "*".into(),
                perspective: None,
                params: Map::new(),
            }
            .target()
        }),
        tenant("document.create", |p| {
            content::DocumentCreate {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                published_id: doc("post"),
                attributes: Map::new(),
                if_exists: content::IfExistsChoice::Fail,
            }
            .target()
        }),
        tenant("document.patch", |p| {
            content::DocumentPatch {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                published_id: doc("post"),
                draft_id: Some(doc("drafts.post")),
                version_id: None,
                patch: Map::new(),
            }
            .target()
        }),
        tenant("document.replace", |p| {
            content::DocumentReplace {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                document: Map::new(),
            }
            .target()
        }),
        tenant("version.create", |p| {
            content::VersionCreate {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                published_id: doc("post"),
                document: None,
                base_id: Some(doc("post")),
                version_id: Some(doc("versions.r1.post")),
                if_base_revision_id: None,
            }
            .target()
        }),
        tenant("document.discard", |p| {
            content::DocumentDiscard {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                draft_id: Some(doc("drafts.post")),
                version_id: None,
                purge: false,
            }
            .target()
        }),
        tenant("document.publish", |p| {
            content::DocumentPublish {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                published_id: doc("post"),
                draft_id: Some(doc("drafts.post")),
                version_id: None,
                if_draft_revision_id: None,
                if_published_revision_id: None,
            }
            .target()
        }),
        tenant("document.unpublish", |p| {
            content::DocumentUnpublish {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                published_id: doc("post"),
                draft_id: Some(doc("drafts.post")),
                version_id: None,
            }
            .target()
        }),
        tenant("document.delete", |p| {
            content::DocumentDelete {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                published_id: doc("post"),
                include_drafts: Vec::new(),
                purge: false,
            }
            .target()
        }),
        tenant("release.create", |p| {
            content::ReleaseCreate {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                release_id: release(),
                metadata: None,
            }
            .target()
        }),
        tenant("release.edit", |p| {
            content::ReleaseEdit {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                release_id: release(),
                patch: Map::new(),
                if_revision_id: None,
            }
            .target()
        }),
        tenant("release.publish", |p| {
            content::ReleasePublish {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                release_id: release(),
                if_revision_id: None,
            }
            .target()
        }),
        tenant("release.schedule", |p| {
            content::ReleaseSchedule {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                release_id: release(),
                publish_at: "2027-01-01T00:00:00Z".into(),
            }
            .target()
        }),
        tenant("release.unschedule", |p| {
            content::ReleaseUnschedule {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                release_id: release(),
                if_revision_id: None,
            }
            .target()
        }),
        tenant("release.archive", |p| {
            content::ReleaseArchive {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                release_id: release(),
                if_revision_id: None,
            }
            .target()
        }),
        tenant("release.unarchive", |p| {
            content::ReleaseUnarchive {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                release_id: release(),
                if_revision_id: None,
            }
            .target()
        }),
        tenant("release.delete", |p| {
            content::ReleaseDelete {
                project: p.id.clone(),
                dataset: p.datasets[0].clone(),
                release_id: release(),
                if_revision_id: None,
            }
            .target()
        }),
    ]
}
