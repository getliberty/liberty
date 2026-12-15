//! `liberty token revoke --project <p> <id>`: deletes the token, which
//! stops authenticating once the authenticator's cached lookup expires
//! (`AuthLimits::token_cache_ttl`, moved past with the authenticator's
//! clock, never a sleep). An unknown id and another project's id fail
//! alike, with a non-zero exit: no cross-project existence oracle.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use liberty_auth::{AuthError, Authenticator, Credentials, TokenAuthenticator};
use liberty_core::{Limits, ProjectId};
use liberty_store::{Store, StoreOptions};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use uuid::Uuid;

use super::harness::{create, liberty, list_json};
use crate::cli::harness::{prepare, run, url_of};

/// The id `token list` shows for the only token of `project`.
fn only_id(url: &str, project: &str) -> String {
    let tokens = list_json(url, project);
    assert_eq!(tokens.len(), 1);
    tokens[0]["id"].as_str().expect("an id").to_owned()
}

#[sqlx::test(migrations = false)]
async fn revoked_token_stops_authenticating_after_the_cache_ttl(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);
    let token = create(&url, "p1", "editor", "ci");
    let id = only_id(&url, "p1");

    let store = Store::from_pool(pool.connect_lazy_with(connect), StoreOptions::TEST).unwrap();
    let limits = Limits::DEFAULT.auth;
    let start = Instant::now();
    let now = Arc::new(Mutex::new(start));
    let clock = Arc::clone(&now);
    let auth = TokenAuthenticator::new(store.catalog().clone(), &limits)
        .with_clock(move || *clock.lock().unwrap());
    let p1: ProjectId = "p1".parse().unwrap();
    let bearer = Credentials::Bearer(token);
    assert!(auth.authenticate(Some(&p1), &bearer).await.is_ok());

    liberty(&url, &["token", "revoke", "--project", "p1", &id]);
    assert_eq!(list_json(&url, "p1"), Vec::<serde_json::Value>::new());
    // Within the time to live the cached lookup still answers (the
    // documented window)…
    *now.lock().unwrap() = start
        + limits
            .token_cache_ttl
            .saturating_sub(Duration::from_millis(1));
    assert!(auth.authenticate(Some(&p1), &bearer).await.is_ok());
    // …and once it ends the table is asked again and refuses.
    *now.lock().unwrap() = start + limits.token_cache_ttl;
    let after = auth.authenticate(Some(&p1), &bearer).await;
    assert!(
        matches!(after, Err(AuthError::SessionNotFound)),
        "{after:?}"
    );
}

/// The error `revoke` prints for `id` in `project` (its `Error:` line; the
/// log lines around it carry times), with the id replaced, after checking
/// it failed.
fn refusal(url: &str, project: &str, id: &str) -> String {
    let output = run(url, &["token", "revoke", "--project", project, id]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    let error = stderr
        .lines()
        .find(|line| line.starts_with("Error: "))
        .unwrap_or_else(|| panic!("no error line in {stderr:?}"));
    error.replace(id, "<id>")
}

#[sqlx::test(migrations = false)]
async fn revoking_another_projects_token_is_not_found(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url, &["p1", "p2"]);
    create(&url, "p2", "editor", "theirs");
    let theirs = only_id(&url, "p2");
    let foreign = refusal(&url, "p1", &theirs);
    let unknown = refusal(&url, "p1", &Uuid::now_v7().to_string());
    assert!(foreign.contains("no token <id> in project p1"), "{foreign}");
    assert!(
        foreign.contains("liberty token list --project p1"),
        "{foreign}"
    );
    assert_eq!(foreign, unknown, "the same answer: no existence oracle");
    // The other project's token is untouched.
    assert_eq!(only_id(&url, "p2"), theirs);
}

#[sqlx::test(migrations = false)]
async fn revoking_twice_is_not_found_the_second_time(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);
    create(&url, "p1", "viewer", "once");
    let id = only_id(&url, "p1");
    liberty(&url, &["token", "revoke", "--project", "p1", &id]);
    let again = refusal(&url, "p1", &id);
    assert!(again.contains("no token <id> in project p1"), "{again}");
}
