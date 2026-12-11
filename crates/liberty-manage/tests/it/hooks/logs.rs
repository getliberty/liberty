//! The delivery log reads (`hook.messages`, `hook.attempts`): newest
//! first, paged and filtered, for webhook readers only; another project's
//! hook and a missing one answer alike, and so does a foreign project.

use liberty_manage::hooks::{AttemptState, Attempts, Messages};
use liberty_manage::{Error, Missing, ProjectRole, Requirement, TargetLevel};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{applied, service};
use crate::fake::{Lake, http, project_member, refused, robot};

/// A hook of `project` with two messages, each with attempts: `m1` failed
/// once then delivered, `m2` failed. Answers the hook's id.
async fn fired(lake: &Lake, project: &str) -> String {
    let hook = format!("{project}hook");
    let statements = [
        "INSERT INTO webhooks (webhook_id, project_id, dataset_name, name, url, http_method,
                               api_version, rule, created_by)
         VALUES ($1 || 'hook', $1, '*', 'Fired', 'https://hooks.example.test/', 'POST', 'v1',
                 '{\"on\": [\"create\"], \"filter\": null, \"projection\": null}', 'u1')",
        "INSERT INTO webhook_messages (message_id, webhook_id, project_id, dataset_name,
                                       document_id, transaction_id, transaction_time, operation,
                                       payload, status, failure_count, result_code)
         VALUES ($1 || '-m1', $1 || 'hook', $1, 'production', 'd1', 't1', now(), 'create',
                 '{}', 'success', 1, 200),
                ($1 || '-m2', $1 || 'hook', $1, 'production', 'd2', 't2', now(), 'update',
                 '{}', 'failure', 3, 500)",
        "INSERT INTO webhook_attempts (attempt_id, message_id, webhook_id, project_id,
                                       started_at, duration_ms, result_code, failure_reason)
         VALUES ($1 || '-a1', $1 || '-m1', $1 || 'hook', $1, now() - interval '3 min', 40, 503, 'http'),
                ($1 || '-a2', $1 || '-m1', $1 || 'hook', $1, now() - interval '2 min', 25, 200, NULL),
                ($1 || '-a3', $1 || '-m2', $1 || 'hook', $1, now() - interval '1 min', 9, NULL, 'timeout')",
    ];
    for statement in statements {
        sqlx::query(statement)
            .bind(project)
            .execute(lake.pool())
            .await
            .unwrap();
    }
    hook
}

fn messages(project: &str, hook: &str, limit: Option<u32>) -> Messages {
    Messages {
        project: project.parse().unwrap(),
        hook: hook.parse().unwrap(),
        offset: None,
        limit,
    }
}

fn attempts(hook: &str, message: Option<&str>, state: Option<AttemptState>) -> Attempts {
    Attempts {
        project: "p1".parse().unwrap(),
        hook: hook.parse().unwrap(),
        message: message.map(str::to_owned),
        state,
        offset: None,
        limit: None,
    }
}

#[sqlx::test(migrations = false)]
async fn webhook_readers_page_through_messages_and_attempts(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let members = [
        (
            robot("admin"),
            project_member("p1", &[ProjectRole::Administrator]),
        ),
        (
            robot("viewer"),
            project_member("p1", &[ProjectRole::Viewer]),
        ),
    ];
    let lake = Lake::with_principals(pool, connect, &members).await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(&lake, dir.path()).await;
    let hook = fired(&lake, "p1").await;
    let admin = http(&robot("admin"));

    let all = applied(&service, &admin, messages("p1", &hook, None), None)
        .await
        .unwrap();
    let shown: Vec<_> = all
        .iter()
        .map(|m| {
            (
                m.id.as_str(),
                m.status.as_str(),
                m.result_code,
                m.failure_count,
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("p1-m2", "failure", Some(500), 3),
            ("p1-m1", "success", Some(200), 1)
        ],
        "newest first"
    );
    let first = applied(&service, &admin, messages("p1", &hook, Some(1)), None)
        .await
        .unwrap();
    assert_eq!(first.len(), 1, "a page of one");

    let ids = |list: Vec<liberty_manage::hooks::DeliveryAttempt>| {
        list.into_iter().map(|a| a.id).collect::<Vec<_>>()
    };
    let every = applied(&service, &admin, attempts(&hook, None, None), None)
        .await
        .unwrap();
    let newest = &every[0];
    assert_eq!(
        (
            newest.failure_reason.as_deref(),
            newest.result_code,
            newest.duration
        ),
        (Some("timeout"), None, 9)
    );
    assert_eq!(ids(every), ["p1-a3", "p1-a2", "p1-a1"]);
    let of_m1 = attempts(&hook, Some("p1-m1"), None);
    assert_eq!(
        ids(applied(&service, &admin, of_m1, None).await.unwrap()),
        ["p1-a2", "p1-a1"],
        "one message's attempts"
    );
    let failed = attempts(&hook, None, Some(AttemptState::Failure));
    assert_eq!(
        ids(applied(&service, &admin, failed, None).await.unwrap()),
        ["p1-a3", "p1-a1"]
    );

    let viewer = http(&robot("viewer"));
    let forbidden = |e: &Error| {
        matches!(
            e,
            Error::Forbidden {
                missing: Requirement::Grant(_)
            }
        )
    };
    refused(
        applied(&service, &viewer, messages("p1", &hook, None), None).await,
        forbidden,
    );
    refused(
        applied(&service, &viewer, attempts(&hook, None, None), None).await,
        forbidden,
    );
    assert!(
        lake.log().await.committed.is_empty(),
        "reads are not audited"
    );
}

#[sqlx::test(migrations = false)]
async fn foreign_and_missing_hooks_have_no_log(pool: PgPoolOptions, connect: PgConnectOptions) {
    let admin = project_member("p1", &[ProjectRole::Administrator]);
    let lake = Lake::new(pool, connect, &[("admin", admin)]).await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(&lake, dir.path()).await;
    let ctx = http(&robot("admin"));
    let theirs = fired(&lake, "p2").await;
    let rival = fired(&lake, "r1").await;
    let no_hook = |e: &Error| matches!(e, Error::NotFound(Missing::Webhook));
    for hook in [theirs.as_str(), "missing"] {
        refused(
            applied(&service, &ctx, messages("p1", hook, None), None).await,
            no_hook,
        );
        refused(
            applied(&service, &ctx, attempts(hook, None, None), None).await,
            no_hook,
        );
    }
    let no_project =
        |e: &Error| matches!(e, Error::NotFound(Missing::Target(TargetLevel::Project)));
    for project in ["r1", "zz404"] {
        refused(
            applied(&service, &ctx, messages(project, &rival, None), None).await,
            no_project,
        );
    }
}
