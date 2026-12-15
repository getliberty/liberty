//! Two `liberty serve` nodes over one database: a membership change, a
//! revoked session or a disabled user committed anywhere reaches the
//! cached session of each node within one access revalidation period
//! (`AuthLimits::access_revalidate`) plus one pass, well inside the
//! session cache's time to live (`AuthLimits::token_cache_ttl`), with no
//! request to the node that made it (decisions
//! 2026-12-17-membership-revocation, 2026-12-17-session-revocation).
//! Human review: auth (revocation latency).

use std::net::SocketAddr;
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use liberty_core::AuthLimits;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::BufReader;
use tokio::process::{ChildStdout, Command as AsyncCommand};

use super::harness::{ChildGuard, free_loopback_addr, run_cli, url_of};
use crate::cli::harness::prepare;

/// The session the test signs `u-ed` in with (any text; its digest is stored).
const SESSION: &str = "5e55105e55105e55105e55105e55105e55105e55105e55105e55105e55105e55";
/// The session of `u-flo`, revoked by one test.
const FLO_SESSION: &str = "f10f10f10f10f10f10f10f10f10f10f10f10f10f10f10f10f10f10f10f10f10f";

/// A running `liberty serve` node, with its stdout kept open.
struct Node {
    child: ChildGuard,
    _stdout: BufReader<ChildStdout>,
    addr: SocketAddr,
}

/// A `liberty serve` node in dev mode for `p1`, ready.
async fn node(url: &str) -> Node {
    let addr = free_loopback_addr();
    let mut child = ChildGuard(Some(
        AsyncCommand::new(env!("CARGO_BIN_EXE_liberty"))
            .args([
                "serve",
                "--listen",
                &addr.to_string(),
                "--database-url",
                url,
            ])
            .args(["--dev-project", "p1", "--dev-user-id", "u-dev"])
            .args([
                "--dev-user-name",
                "Dev",
                "--dev-user-email",
                "dev@example.test",
            ])
            .env_clear()
            .env(
                "LIBERTY_DEV_TOKEN",
                "sk-dev-revocation-test-token-0123456789",
            )
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn liberty serve"),
    ));
    let stdout = child.wait_ready().await;
    Node {
        child,
        _stdout: stdout,
        addr,
    }
}

/// Creates a new draft on the node at `addr` with `session`: the answer's
/// status.
async fn write(addr: SocketAddr, session: &'static str) -> u16 {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let url = format!("http://{addr}/v2025-02-19/data/mutate/d1");
    let host = format!("p1.localhost:{}", addr.port());
    let body = serde_json::json!({"mutations": [{"create": {"_id": format!("drafts.w{id}"), "_type": "post"}}]});
    tokio::task::spawn_blocking(move || {
        let answer = ureq::post(&url)
            .header("Host", &host)
            .header("Authorization", &format!("Bearer {session}"))
            .header("Content-Type", "application/json")
            .config()
            .http_status_as_error(false)
            .build()
            .send(body.to_string())
            .expect("POST /data/mutate");
        answer.status().as_u16()
    })
    .await
    .expect("spawn_blocking join")
}

/// What one change is expected to do: `session`'s writes go from
/// `before` to `after` on every node.
struct Expect {
    session: &'static str,
    before: u16,
    after: u16,
}

/// Polls every node with writes of `session` until each answers `settled`,
/// failing when one answers anything but `before` or `settled`, or still
/// answers `before` after `bound` from `since`.
async fn settle(
    nodes: &[Node],
    session: &'static str,
    (before, settled): (u16, u16),
    since: Instant,
    bound: Duration,
) {
    for (index, node) in nodes.iter().enumerate() {
        loop {
            let status = write(node.addr, session).await;
            if status == settled {
                break;
            }
            assert_eq!(status, before, "node {index}");
            let waited = since.elapsed();
            assert!(
                waited < bound,
                "node {index} still answers {before} after {waited:?}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}

/// Runs `statement`, then expects every node, its session cache warm, to
/// go from `expect.before` to `expect.after` within the revalidation bound.
async fn change(db: &PgPool, nodes: &[Node], statement: &'static str, expect: Expect) {
    let Expect {
        session,
        before,
        after,
    } = expect;
    let limits = AuthLimits::DEFAULT;
    // One period plus a statement, with slack for a loaded machine: still
    // well inside the time to live, so no cache entry merely expired.
    let bound = limits.access_revalidate * 4;
    assert!(bound < limits.token_cache_ttl);
    let warm = limits.token_cache_ttl * 2;
    settle(nodes, session, (after, before), Instant::now(), warm).await;
    sqlx::query(statement)
        .execute(db)
        .await
        .expect("access change");
    settle(nodes, session, (before, after), Instant::now(), bound).await;
}

/// Creates editor `id` of `p1` signed in with `session`, as the CLI and a
/// login would.
async fn editor(url: &str, db: &PgPool, id: &str, session: &str) {
    let email = format!("{id}@example.test");
    let user = [
        "user", "create", "--email", &email, "--name", id, "--id", id,
    ];
    run_cli(url, &user, Some("editor-pass-12345\n"));
    let member = [
        "member",
        "add",
        "--project",
        "p1",
        "--user",
        id,
        "--role",
        "editor",
    ];
    run_cli(url, &member, None);
    sqlx::query(
        "INSERT INTO sessions (user_id, token_sha256, expires_at)
         VALUES ($1, sha256(convert_to($2, 'UTF8')), now() + interval '1 hour')",
    )
    .bind(id)
    .bind(session)
    .execute(db)
    .await
    .expect("insert session");
}

#[sqlx::test(migrations = false)]
async fn a_membership_change_reaches_every_node_within_the_revalidation_bound(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);
    let db = pool.connect_with(connect).await.expect("connect test db");
    editor(&url, &db, "u-ed", SESSION).await;
    let nodes = [node(&url).await, node(&url).await];

    let ed = |before, after| Expect {
        session: SESSION,
        before,
        after,
    };
    let viewer = "UPDATE memberships SET role_name = 'viewer' WHERE user_id = 'u-ed'";
    change(&db, &nodes, viewer, ed(200, 403)).await;
    let editor = "UPDATE memberships SET role_name = 'editor' WHERE user_id = 'u-ed'";
    change(&db, &nodes, editor, ed(403, 200)).await;
    // Removed, the session's user is signed in with no role in p1 (owner
    // decisions F6): refused as a signed-in caller without access.
    let removal = "DELETE FROM memberships WHERE user_id = 'u-ed'";
    change(&db, &nodes, removal, ed(200, 403)).await;

    for node in nodes {
        node.child.terminate().await;
    }
}

#[sqlx::test(migrations = false)]
async fn a_revoked_session_or_disabled_user_reaches_every_node_within_the_revalidation_bound(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);
    let db = pool.connect_with(connect).await.expect("connect test db");
    editor(&url, &db, "u-ed", SESSION).await;
    editor(&url, &db, "u-flo", FLO_SESSION).await;
    let nodes = [node(&url).await, node(&url).await];

    // Logging out everywhere (`liberty user revoke-sessions`).
    let revoked = "UPDATE sessions SET revoked_at = now() WHERE user_id = 'u-flo'";
    let flo = Expect {
        session: FLO_SESSION,
        before: 200,
        after: 401,
    };
    change(&db, &nodes, revoked, flo).await;
    let disabled = "UPDATE users SET disabled_at = now() WHERE user_id = 'u-ed'";
    let ed = Expect {
        session: SESSION,
        before: 200,
        after: 401,
    };
    change(&db, &nodes, disabled, ed).await;

    for node in nodes {
        node.child.terminate().await;
    }
}
