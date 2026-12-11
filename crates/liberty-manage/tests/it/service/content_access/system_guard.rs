//! H1 regression tests: a `drafts`-level MCP agent can never arm
//! `_system.delete: true` via `document.create`, `version.create`,
//! `document.replace`, or `document.patch`, while legitimate
//! `document.unpublish` at `publish` level with confirmation still works.

use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use liberty_core::{DatasetScope, Rev};
use liberty_manage::{Confirm, Error, Mode, Outcome, ProjectIdentity, content};
use liberty_wire::actions::Action as WireAction;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{seed_rev, setup_member};
use crate::fake::{Lake, mcp};

type RecordedWrites = Arc<Mutex<Vec<(bool, String)>>>;

struct RecordingReader {
    writes: RecordedWrites,
}

impl RecordingReader {
    fn new() -> (Self, RecordedWrites) {
        let writes = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                writes: Arc::clone(&writes),
            },
            writes,
        )
    }
}

impl content::Reader for RecordingReader {
    fn read(
        &self,
        _identity: ProjectIdentity,
        _scope: DatasetScope,
        _read: content::Read,
    ) -> BoxFuture<'_, liberty_manage::Result<Value>> {
        Box::pin(async { Ok(json!(null)) })
    }

    fn write(
        &self,
        _identity: ProjectIdentity,
        _scope: DatasetScope,
        action: WireAction<Value, Value>,
        dry_run: bool,
        _if_revision: Option<Rev>,
    ) -> BoxFuture<'_, liberty_manage::Result<Value>> {
        let kind = match &action {
            WireAction::Unpublish(_) => "unpublish",
            WireAction::VersionUnpublish(_) => "version_unpublish",
            _ => "other",
        };
        self.writes.lock().unwrap().push((dry_run, kind.to_owned()));
        Box::pin(async { Ok(json!({"transactionId": "tx-1"})) })
    }
}

#[sqlx::test(migrations = false)]
async fn drafts_agent_cannot_arm_system_delete_via_any_write_command(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect, &[]).await;
    let (editor, _) = setup_member(&lake, "u-editor", "editor", "drafts").await;
    let (reader, writes) = RecordingReader::new();
    let service = lake.service().with_project_reads(
        content::Selection::Local("p1".parse().unwrap()),
        lake.store(),
        reader,
    );
    let ctx = mcp(&editor);

    let attempts = [
        (
            "document.create",
            json!({
                "project": "p1",
                "dataset": "production",
                "publishedId": "post-1",
                "attributes": {
                    "_id": "versions.r1.post-1",
                    "_type": "post",
                    "_system": {"delete": true}
                }
            }),
        ),
        (
            "version.create",
            json!({
                "project": "p1",
                "dataset": "production",
                "publishedId": "post-1",
                "document": {
                    "_id": "versions.r1.post-1",
                    "_type": "post",
                    "_system": {"delete": true}
                }
            }),
        ),
        (
            "document.replace",
            json!({
                "project": "p1",
                "dataset": "production",
                "document": {
                    "_id": "versions.r1.post-1",
                    "_type": "post",
                    "_system": {"delete": true}
                }
            }),
        ),
        (
            "document.patch",
            json!({
                "project": "p1",
                "dataset": "production",
                "publishedId": "post-1",
                "versionId": "versions.r1.post-1",
                "patch": {"set": {"_system.delete": true}}
            }),
        ),
    ];

    for (cmd, input) in attempts {
        let err = service
            .run_named(&ctx, cmd, input, Mode::Apply, None)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "{cmd}: {err:?}");
    }
    assert!(
        writes.lock().unwrap().is_empty(),
        "rejected _system payloads must never reach the write port"
    );
}

#[sqlx::test(migrations = false)]
async fn legitimate_document_unpublish_still_works_at_publish_level_with_confirmation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect, &[]).await;
    let (editor, ds_id) = setup_member(&lake, "u-editor", "editor", "publish").await;
    seed_rev(
        lake.pool(),
        ds_id,
        "post-1",
        1,
        ("rev-1", "", "u-editor", "Live post"),
    )
    .await;

    let (reader, writes) = RecordingReader::new();
    let service = lake.service().with_project_reads(
        content::Selection::Local("p1".parse().unwrap()),
        lake.store(),
        reader,
    );
    let ctx = mcp(&editor);
    let input = json!({
        "project": "p1",
        "dataset": "production",
        "publishedId": "post-1",
        "versionId": "versions.r1.post-1"
    });

    let err = service
        .run_named(&ctx, "document.unpublish", input.clone(), Mode::Apply, None)
        .await
        .unwrap_err();
    let Error::ConfirmationRequired(question) = err else {
        panic!("expected ConfirmationRequired, got {err:?}");
    };
    let confirm = Confirm::Answered(question.answered());
    let applied = service
        .run_named(
            &ctx,
            "document.unpublish",
            input,
            Mode::Apply,
            Some(&confirm),
        )
        .await
        .unwrap();
    assert!(matches!(applied, Outcome::Applied(_)), "{applied:?}");

    let recorded = writes.lock().unwrap().clone();
    assert_eq!(
        recorded,
        vec![
            (true, "version_unpublish".to_owned()),
            (true, "version_unpublish".to_owned()),
            (false, "version_unpublish".to_owned()),
        ]
    );
}
