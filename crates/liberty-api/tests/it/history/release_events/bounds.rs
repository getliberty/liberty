//! Per-transition body grants, fail-closed pruned release docs, and bounded
//! row scanning for release activity events.

use std::num::NonZeroUsize;

use http::StatusCode;
use liberty_auth::{CompiledGrants, GrantSpec, Identity, PermissionSet, RoleDefinition, RoleName};
use liberty_core::{DatasetScope, HistoryLimits, Limits, Permission, ReleaseId};
use liberty_mutate::ReleaseAction;
use liberty_store::{ReadAccess, ReleaseActivityKind, ReleaseEventsRequest, StoreOptions};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{BASE, commit_release};
use crate::data::lake;
use crate::grants_read::fixture::GrantEnv;
use crate::history::m5::{commit_muts, wait_sequenced};

#[sqlx::test]
async fn per_transition_grant_hides_denied_states_and_pruned_release_fails_closed(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = GrantEnv::new(pool, &connect, &[]).await;
    let ds = env
        .store
        .dataset(&DatasetScope {
            project: "p1".parse().unwrap(),
            dataset: "d1".parse().unwrap(),
        })
        .await
        .unwrap();
    let db = PgPoolOptions::new()
        .max_connections(2)
        .connect_lazy_with(connect.clone());
    let r3: ReleaseId = "r3".parse().unwrap();

    commit_release(
        &env.store,
        &ds,
        "t-r3-create",
        "u1",
        ReleaseAction::Create {
            release: r3.clone(),
            metadata: None,
        },
    )
    .await;
    commit_release(
        &env.store,
        &ds,
        "t-r3-sched",
        "u1",
        ReleaseAction::Schedule {
            release: r3.clone(),
            publish_at: "2030-01-01T00:00:00Z".parse().unwrap(),
        },
    )
    .await;
    commit_release(
        &env.store,
        &ds,
        "t-r3-pub",
        "u1",
        ReleaseAction::Publish {
            release: r3,
            if_revision: None,
        },
    )
    .await;

    // A release whose release doc log rows are pruned by retention while version rows remain.
    let r4: ReleaseId = "r4".parse().unwrap();
    commit_release(
        &env.store,
        &ds,
        "t-r4-create",
        "u1",
        ReleaseAction::Create {
            release: r4,
            metadata: None,
        },
    )
    .await;
    commit_muts(
        &env.store,
        &ds,
        "t-r4-add",
        "u1",
        r#"[{"create":{"_id":"versions.r4.pub-1","_type":"post","title":"Orphaned"}}]"#,
    )
    .await;
    wait_sequenced(&db).await;

    sqlx::query("DELETE FROM txn_docs WHERE doc_id = '_.releases.r4'")
        .execute(&db)
        .await
        .unwrap();

    // Grant only allows reading/history when state == "published".
    env.create_role(
        "published-release-only",
        "Published Release Only",
        r#"[{"filter":"state == \"published\"","permissions":["read","history"]}]"#,
    )
    .await;
    let pub_tok = env
        .session_for("u-pub-only", "published-release-only")
        .await;

    let (status, body) = env.get_json(&format!("{BASE}/r3"), Some(&pub_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let kinds: Vec<&str> = body["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        vec!["publishRelease"],
        "denied earlier lifecycle transitions (active/scheduled) must never leak: {body}"
    );

    // Body-dependent grant against pruned release doc (`last_doc = None`) must fail closed.
    env.create_role(
        "post-and-published",
        "Post And Published",
        r#"[{"filter":"_type == \"post\" || state == \"published\"","permissions":["read","history"]}]"#,
    )
    .await;
    let pruned_tok = env.session_for("u-pruned", "post-and-published").await;
    let (status, body) = env.get_json(&format!("{BASE}/r4"), Some(&pruned_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["events"].as_array().unwrap().len(),
        0,
        "pruned release doc with body-dependent grant must fail closed: {body}"
    );
}

#[sqlx::test]
async fn release_events_scan_cap_bounds_work_and_pages_cleanly(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let options = StoreOptions {
        history: HistoryLimits {
            max_release_event_scan_rows: NonZeroUsize::new(3).unwrap(),
            ..Limits::DEFAULT.history
        },
        ..StoreOptions::TEST
    };
    let store = lake::store_over(pool.connect_lazy_with(connect.clone()), &options, &[]).await;
    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    };
    let ds = store.dataset(&scope).await.unwrap();
    let db = PgPoolOptions::new()
        .max_connections(2)
        .connect_lazy_with(connect);
    let r5: ReleaseId = "r5".parse().unwrap();

    commit_release(
        &store,
        &ds,
        "t-r5-create",
        "u1",
        ReleaseAction::Create {
            release: r5.clone(),
            metadata: None,
        },
    )
    .await;
    for i in 0..7 {
        commit_muts(
            &store,
            &ds,
            &format!("t-r5-sec-{i}"),
            "u1",
            &format!(
                r#"[{{"create":{{"_id":"versions.r5.sec-{i}","_type":"secret","title":"Hidden"}}}}]"#
            ),
        )
        .await;
    }
    wait_sequenced(&db).await;

    let def = RoleDefinition {
        name: RoleName::new("release-only").unwrap(),
        title: "Release Only".to_owned(),
        grants: vec![GrantSpec {
            filter: r#"_type == "system.release""#.to_owned(),
            permissions: PermissionSet::from_slice(&[Permission::History]),
        }],
    };
    let compiled = CompiledGrants::compile(&def).unwrap();
    let access = ReadAccess::Granted(
        compiled
            .history_grant(&Identity::anonymous(), &scope)
            .unwrap(),
    );

    let mut cursor = None;
    let mut pages = 0usize;
    let mut collected = Vec::new();
    loop {
        let page = store
            .release_events(
                &ds,
                access.clone(),
                &ReleaseEventsRequest {
                    release: r5.clone(),
                    limit: NonZeroUsize::new(1).unwrap(),
                    before: cursor,
                },
            )
            .await
            .unwrap();
        pages += 1;
        collected.extend(page.events);
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
        assert!(pages <= 10, "scan pagination must make forward progress");
    }
    assert!(
        pages >= 3,
        "expected scan cap (3 rows/page) over 7 denied rows to split across >=3 pages, got {pages}"
    );
    assert_eq!(collected.len(), 1);
    assert_eq!(collected[0].kind, ReleaseActivityKind::CreateRelease);
}
