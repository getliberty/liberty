//! Who may see and change a project's webhooks: administrators and
//! Developer users (decision `2026-12-16-developer-infrastructure-grants`);
//! not viewers, editors, nor Developer robots. Another tenant's project
//! and a missing one answer alike, and so does a hook of another project.

use liberty_manage::hooks::Get;
use liberty_manage::{Error, Missing, Principal, ProjectRole, Requirement, TargetLevel};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{applied, create, delete, list, service, update};
use crate::fake::{Lake, http, project_member, refused, robot};

/// A hook of `project` stored directly, as `name`.
async fn seeded(lake: &Lake, project: &str, name: &str) -> String {
    sqlx::query_scalar(
        "INSERT INTO webhooks (webhook_id, project_id, dataset_name, name, url, http_method,
                               api_version, rule, created_by)
         VALUES ($1 || $2, $1, '*', $2, 'https://hooks.example.test/', 'POST', 'v1',
                 '{\"on\": [\"create\"], \"filter\": null, \"projection\": null}', 'u1')
         RETURNING webhook_id",
    )
    .bind(project)
    .bind(name)
    .fetch_one(lake.pool())
    .await
    .unwrap()
}

fn get(project: &str, hook: &str) -> Get {
    Get {
        project: project.parse().unwrap(),
        hook: hook.parse().unwrap(),
    }
}

#[sqlx::test(migrations = false)]
async fn only_project_managers_read_and_change_hooks(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use ProjectRole::{Administrator, Developer, Editor, Viewer};
    let user = Principal::User("dev-user".parse().unwrap());
    let members = [
        (robot("admin"), project_member("p1", &[Administrator])),
        (robot("viewer"), project_member("p1", &[Viewer])),
        (robot("editor"), project_member("p1", &[Editor])),
        (robot("dev-robot"), project_member("p1", &[Developer])),
        (user.clone(), project_member("p1", &[Developer])),
    ];
    let lake = Lake::with_principals(pool, connect, &members).await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(&lake, dir.path()).await;
    let id = seeded(&lake, "p1", "kept").await;
    let forbidden = |e: &Error| {
        matches!(
            e,
            Error::Forbidden {
                missing: Requirement::Grant(_)
            }
        )
    };
    for denied in [robot("viewer"), robot("editor"), robot("dev-robot")] {
        let ctx = http(&denied);
        refused(applied(&service, &ctx, list("p1"), None).await, forbidden);
        refused(
            applied(&service, &ctx, get("p1", &id), None).await,
            forbidden,
        );
        refused(
            applied(&service, &ctx, create("p1", json!({})), None).await,
            forbidden,
        );
        refused(
            applied(&service, &ctx, update("p1", &id, json!({})), None).await,
            forbidden,
        );
        refused(
            applied(&service, &ctx, delete("p1", &id), None).await,
            forbidden,
        );
    }
    assert_eq!(
        lake.log().await.denied.len(),
        15,
        "each refusal is audited, reads too"
    );
    for allowed in [robot("admin"), user] {
        let ctx = http(&allowed);
        assert_eq!(
            applied(&service, &ctx, get("p1", &id), None)
                .await
                .unwrap()
                .name,
            "kept"
        );
    }
}

#[sqlx::test(migrations = false)]
async fn foreign_and_missing_hooks_answer_alike(pool: PgPoolOptions, connect: PgConnectOptions) {
    let admin = project_member("p1", &[ProjectRole::Administrator]);
    let lake = Lake::new(pool, connect, &[("admin", admin)]).await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(&lake, dir.path()).await;
    let ctx = http(&robot("admin"));
    let theirs = seeded(&lake, "p2", "theirs").await;
    let rival = seeded(&lake, "r1", "rival").await;
    let no_hook = |e: &Error| matches!(e, Error::NotFound(Missing::Webhook));
    for hook in [theirs.as_str(), "missing"] {
        refused(
            applied(&service, &ctx, get("p1", hook), None).await,
            no_hook,
        );
        refused(
            applied(
                &service,
                &ctx,
                update("p1", hook, json!({"name": "x"})),
                None,
            )
            .await,
            no_hook,
        );
        refused(
            applied(&service, &ctx, delete("p1", hook), None).await,
            no_hook,
        );
    }
    let no_project =
        |e: &Error| matches!(e, Error::NotFound(Missing::Target(TargetLevel::Project)));
    for project in ["r1", "zz404"] {
        refused(
            applied(&service, &ctx, list(project), None).await,
            no_project,
        );
        refused(
            applied(&service, &ctx, get(project, &rival), None).await,
            no_project,
        );
        refused(
            applied(&service, &ctx, create(project, json!({})), None).await,
            no_project,
        );
        refused(
            applied(&service, &ctx, update(project, &rival, json!({})), None).await,
            no_project,
        );
        refused(
            applied(&service, &ctx, delete(project, &rival), None).await,
            no_project,
        );
    }
    let names: Vec<String> =
        sqlx::query_scalar("SELECT name FROM webhooks WHERE deleted_at IS NULL ORDER BY name")
            .fetch_all(lake.pool())
            .await
            .unwrap();
    assert_eq!(names, ["rival", "theirs"], "nothing changed");
}
