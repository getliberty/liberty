//! `dataset.fork` command test matrix through `liberty_manage::Service`:
//! authorization, tenant isolation, validation, HEAD fork, private ACL
//! inheritance, dry-run preview + rollback, and audit trail. Time-travel and
//! retention fail-closed tests live in `fork/time_travel.rs`.

mod time_travel;

use std::convert::Infallible;
use std::time::Duration;

use liberty_core::{AclMode, DatasetScope, Sha1Hex, Sha256Hex, TransactionId};
use liberty_manage::datasets::{Fork, Visibility};
use liberty_manage::{
    Conflict, Error, Missing, Mode, Outcome, Principal, ProjectRole, Requirement, TargetLevel,
    ValidationError,
};
use liberty_store::{DocumentBody, NewBlob};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{create, stored};
use crate::fake::{Lake, applied, mcp, project_member, refused, robot};

fn user(id: &str) -> Principal {
    Principal::User(id.parse().unwrap())
}

pub(super) fn fork_cmd(project: &str, source: &str, target: &str) -> Fork {
    Fork {
        project: project.parse().unwrap(),
        source: source.parse().unwrap(),
        target: target.parse().unwrap(),
        acl_mode: None,
        description: None,
        at_time: None,
        at_revision: None,
    }
}

pub(super) async fn import_and_sequence(
    lake: &Lake,
    project: &str,
    dataset: &str,
    docs: &[String],
) -> TransactionId {
    let scope = DatasetScope {
        project: project.parse().unwrap(),
        dataset: dataset.parse().unwrap(),
    };
    let store = lake.store();
    let handle = store.dataset(&scope).await.unwrap();
    let bodies: Vec<Result<DocumentBody, Infallible>> = docs
        .iter()
        .map(|json| Ok(DocumentBody::from_json(json.clone()).unwrap()))
        .collect();
    let report = store.import(&handle, bodies, "u1").await.unwrap();
    let txn = report.transaction;
    let mut sweeper = store.sequencer_sweeper();
    for _ in 0..40 {
        sweeper.sweep().await.unwrap();
        let durable: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.txn_seq WHERE dataset_id = $1 AND txn_id = $2
             AND seq <= (SELECT liberty_write.durable_seq_ceiling($1))",
        )
        .bind(handle.id)
        .bind(txn.as_str())
        .fetch_one(lake.pool())
        .await
        .unwrap();
        if durable > 0 {
            return txn;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    panic!("transaction {txn} did not become durable");
}

pub(super) async fn fork_lake(pool: PgPoolOptions, connect: PgConnectOptions) -> Lake {
    use ProjectRole::{Administrator, Contributor, Developer, Editor, Viewer};
    let members = [
        (robot("admin"), project_member("p1", &[Administrator])),
        (user("dev-user"), project_member("p1", &[Developer])),
        (robot("dev-robot"), project_member("p1", &[Developer])),
        (robot("editor"), project_member("p1", &[Editor])),
        (robot("contributor"), project_member("p1", &[Contributor])),
        (robot("viewer"), project_member("p1", &[Viewer])),
    ];
    Lake::with_principals(pool, connect, &members).await
}

#[sqlx::test(migrations = false)]
async fn dataset_fork_authorization_and_tenant_isolation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = fork_lake(pool, connect).await;
    let service = lake.service();
    let forbidden = |err: &Error| {
        matches!(
            err,
            Error::Forbidden {
                missing: Requirement::Grant(_)
            }
        )
    };
    for denied in [
        robot("viewer"),
        robot("editor"),
        robot("contributor"),
        robot("dev-robot"),
    ] {
        let res = applied(
            &service,
            &mcp(&denied),
            fork_cmd("p1", "production", "denied"),
            None,
        )
        .await;
        refused(res, forbidden);
    }
    assert_eq!(lake.log().await.denied.len(), 4);

    let admin = mcp(&robot("admin"));
    for project in ["p2", "r1", "nosuch"] {
        let res = applied(&service, &admin, fork_cmd(project, "production", "x"), None).await;
        refused(res, |err| {
            matches!(err, Error::NotFound(Missing::Target(TargetLevel::Project)))
        });
    }

    let missing_src = applied(&service, &admin, fork_cmd("p1", "nosuch", "x"), None).await;
    refused(missing_src, |err| {
        matches!(err, Error::NotFound(Missing::Target(TargetLevel::Dataset)))
    });

    let by_dev = applied(
        &service,
        &mcp(&user("dev-user")),
        fork_cmd("p1", "production", "dev-fork"),
        None,
    )
    .await
    .unwrap();
    assert_eq!(by_dev.summary.name.as_str(), "dev-fork");

    let clash = applied(
        &service,
        &admin,
        fork_cmd("p1", "production", "dev-fork"),
        None,
    )
    .await;
    refused(clash, |err| {
        matches!(err, Error::Conflict(Conflict::DatasetExists))
    });

    let same = applied(
        &service,
        &admin,
        fork_cmd("p1", "production", "production"),
        None,
    )
    .await;
    refused(same, |err| {
        matches!(
            err,
            Error::Invalid(ValidationError::Field {
                field: "target",
                ..
            })
        )
    });
}

#[sqlx::test(migrations = false)]
async fn dataset_fork_head_preserves_private_acl_dry_runs_and_audits(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = fork_lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));

    applied(
        &service,
        &admin,
        create("p1", "vault", Visibility::Private),
        None,
    )
    .await
    .unwrap();
    let sha1 = "0123456789abcdef0123456789abcdef01234567";
    let sha1_hex: Sha1Hex = sha1.parse().unwrap();
    let sha256_hex: Sha256Hex = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        .parse()
        .unwrap();
    let project_id = "p1".parse().unwrap();
    let store = lake.store();
    let blobs = store.catalog().asset_blobs();
    blobs
        .claim(
            &project_id,
            &NewBlob {
                sha256: sha256_hex,
                sha1: sha1_hex,
                size: 42,
                probe: None,
            },
            Duration::from_secs(60),
        )
        .await
        .unwrap();
    blobs.mark_stored(&project_id, &sha256_hex).await.unwrap();
    let asset_id = format!("image-{sha1}-10x10-png");
    import_and_sequence(
        &lake,
        "p1",
        "vault",
        &[
            r#"{"_id":"doc-1","_type":"post","title":"Secret"}"#.to_owned(),
            r#"{"_id":"drafts.doc-1","_type":"post","title":"Secret Draft"}"#.to_owned(),
            format!(
                r#"{{"_id":"{asset_id}","_type":"sanity.imageAsset","path":"images/p1/vault/{sha1}-10x10.png","url":"https://cdn.example.test/images/p1/vault/{sha1}-10x10.png"}}"#
            ),
        ],
    )
    .await;

    let planned = service
        .run(
            &admin,
            fork_cmd("p1", "vault", "vault-copy"),
            Mode::DryRun,
            None,
        )
        .await
        .unwrap();
    let Outcome::WouldApply(event) = planned else {
        panic!("expected WouldApply, got {planned:?}");
    };
    assert_eq!(
        serde_json::to_value(event.change()).unwrap(),
        json!({"after": {"dataset": "vault-copy", "source": "vault", "aclMode": "private"}})
    );
    assert_eq!(
        stored(&lake, "p1").await,
        ["production public", "vault private"]
    );

    let forked = applied(
        &service,
        &admin,
        fork_cmd("p1", "vault", "vault-copy"),
        None,
    )
    .await
    .unwrap();
    assert_eq!(forked.summary.name.as_str(), "vault-copy");
    assert_eq!(forked.summary.acl_mode, AclMode::Private);
    assert_eq!(forked.source.as_str(), "vault");
    assert_eq!(forked.documents_copied, 3);
    assert_eq!(forked.assets_linked, 1);
    assert_eq!(forked.source_seq, None);

    let asset_body: String = sqlx::query_scalar(
        "SELECT d.body FROM public.documents d
         JOIN public.live_datasets ds ON ds.dataset_id = d.dataset_id
         WHERE ds.project_id = 'p1' AND ds.name = 'vault-copy' AND d.id = $1",
    )
    .bind(&asset_id)
    .fetch_one(lake.pool())
    .await
    .unwrap();
    assert!(asset_body.contains("images/p1/vault-copy/"));

    let log = lake.log().await;
    let fork_row = log
        .committed
        .iter()
        .find(|row| row.command == "dataset.fork")
        .expect("dataset.fork audit row");
    assert_eq!(fork_row.target, "vault-copy");
    let change: serde_json::Value =
        serde_json::from_str(fork_row.change.as_deref().unwrap()).unwrap();
    assert_eq!(
        change,
        json!({"after": {"dataset": "vault-copy", "source": "vault", "aclMode": "private"}})
    );
}
