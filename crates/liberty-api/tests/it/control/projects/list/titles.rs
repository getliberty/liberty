//! HTTP role title budgets for memberships shared across projects.

use http::StatusCode;
use liberty_core::Limits;
use liberty_store::{NewRole, Store};
use serde_json::json;
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgConnection, PgPoolOptions};

use super::Fixture;
use crate::control::session::{self, PROJECT};

const STAFF: &str = "staff";
const OUTPUT_BYTES: usize = 4096;

fn oversize(response: &liberty_testkit::TestResponse) {
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(response.json()["error"]["type"], "validationError");
}

async fn bounded(pool: PgPoolOptions, connect: PgConnectOptions) -> Fixture {
    let mut limits = Limits::DEFAULT.query;
    limits.memory.output = OUTPUT_BYTES as u64;
    let fx = Fixture::configured(pool, connect, |state| state.query_limits(limits)).await;
    fx.add_projects(1).await;
    fx
}

async fn set_title(store: &Store, project: &str, title: &str) {
    store
        .access()
        .roles()
        .upsert_custom(NewRole {
            project: &project.parse().unwrap(),
            name: STAFF,
            title,
            description: "",
            grants_json: "[]",
        })
        .await
        .unwrap();
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn project_results_bound_repeated_titles_and_escaped_json_across_the_whole_list(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = bounded(pool, connect).await;
    let projects = [PROJECT, "q0"];
    let title = "🌍".repeat(200);
    for id in projects {
        set_title(&fx.store, id, &title).await;
    }
    let alice = fx.member("alice", STAFF, &projects).await;
    fx.member("bob", STAFF, &projects).await;
    let get = async |host: &str, path: &str| {
        fx.server
            .request("GET", host, path, &[("authorization", &alice)])
            .await
    };
    let list = "/v2025-02-19/projects";
    let one = format!("{list}/{PROJECT}");
    for id in projects {
        let single = get(&format!("{id}.localhost"), &format!("{list}/{id}")).await;
        assert_eq!(single.status, StatusCode::OK);
        let body = single.json();
        assert_eq!(body["members"][1]["roles"][0]["title"], title);
    }
    assert_eq!(get(session::HOST, list).await.status, StatusCode::OK);
    // Two individually valid projects exceed the same shared response budget.
    oversize(&get("localhost", list).await);
    // Raw titles fit but escaping them pushes the wire body over the limit.
    set_title(&fx.store, PROJECT, &"\"".repeat(1200)).await;
    oversize(&get(session::HOST, &one).await);
    // Even the repeated title copies alone now exceed the full budget.
    set_title(&fx.store, PROJECT, &"x".repeat(2100)).await;
    oversize(&get(session::HOST, &one).await);
    oversize(&get(session::HOST, list).await);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn user_title_budget_counts_only_the_roles_returned_for_this_host(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = bounded(pool, connect).await;
    set_title(&fx.store, PROJECT, "Desk").await;
    set_title(&fx.store, "q0", &"x".repeat(OUTPUT_BYTES + 1)).await;
    let alice = fx.member("alice", STAFF, &[PROJECT, "q0"]).await;
    let get = async |host: &str| {
        fx.server
            .request(
                "GET",
                host,
                "/v2025-02-19/users/me",
                &[("authorization", &alice)],
            )
            .await
    };
    // A global session lists only the first membership for each role name.
    for host in ["localhost", session::HOST] {
        let response = get(host).await;
        assert_eq!(response.status, StatusCode::OK);
        assert_eq!(
            response.json()["roles"],
            json!([{"name": STAFF, "title": "Desk"}])
        );
    }
    oversize(&get("q0.localhost").await);
    // Escaping doubles these bytes before adding the rest of the user.
    set_title(&fx.store, "q0", &"\"".repeat(OUTPUT_BYTES / 2)).await;
    oversize(&get("q0.localhost").await);
}

/// Revoke membership between reach and the batch membership read. A title
/// in the now hidden project must not reject the remaining project.
#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn revoked_project_is_removed_before_charging_its_titles(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut control = PgConnection::connect_with(&connect).await.unwrap();
    let fx = bounded(pool, connect).await;
    set_title(&fx.store, "q0", &"x".repeat(OUTPUT_BYTES + 1)).await;
    let alice = fx.member("alice", "viewer", &[PROJECT, "q0"]).await;
    fx.member("bob", STAFF, &["q0"]).await;

    let (listed, _) = revoke_during_read(&mut control, "alice", fx.list(&alice)).await;
    assert_eq!(super::ids(&listed), [PROJECT]);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn a_removed_project_session_is_not_synthesized_as_a_token_member(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut control = PgConnection::connect_with(&connect).await.unwrap();
    let fx = bounded(pool, connect).await;
    set_title(&fx.store, "q0", &"x".repeat(OUTPUT_BYTES + 1)).await;
    fx.member("bob", STAFF, &["q0"]).await;
    // Both refuse the stranger the session now is, as the project host's
    // membership rule does (decision 2026-12-18-session-admission-fix).
    for (user, path) in [("alice", "/v1/projects"), ("carol", "/v1/projects/q0")] {
        let bearer = fx.member(user, "viewer", &["q0"]).await;
        let auth = [("authorization", bearer.as_str())];
        let request = fx.server.request("GET", "q0.localhost", path, &auth);
        let response = revoke_during_read(&mut control, user, request).await;
        assert_eq!(response.status, StatusCode::FORBIDDEN, "{path}");
    }
}

async fn revoke_during_read<T>(
    control: &mut PgConnection,
    user: &str,
    request: impl Future<Output = T>,
) -> T {
    // Authentication or reach reads memberships first. The next query reads projects. Block
    // only that step and observe the actual lock wait instead of sleeping.
    let mut lock = control.begin().await.unwrap();
    sqlx::query("LOCK TABLE public.projects IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    tokio::pin!(request);
    tokio::select! {
        _reply = &mut request => panic!("request returned before reading projects"),
        () = async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted
                 AND relation = 'public.projects'::regclass
                 AND pg_backend_pid() = ANY(pg_blocking_pids(pid)))",
            )
            .fetch_one(&mut *lock)
            .await
            .unwrap() {
                tokio::task::yield_now().await;
            }
        } => {}
    }
    // Removed in the locking transaction: the removal moves the project's
    // access generation (a `projects` write), and it commits as the lock
    // is released, while the request waits on `projects`.
    let removed =
        sqlx::query("DELETE FROM public.memberships WHERE project_id = 'q0' AND user_id = $1")
            .bind(user)
            .execute(&mut *lock)
            .await
            .unwrap();
    assert_eq!(removed.rows_affected(), 1);
    lock.commit().await.unwrap();
    request.await
}
