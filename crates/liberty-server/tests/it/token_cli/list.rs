//! `liberty token list --project <p>`: one line per token of that project
//! (id, label, role, created, last used), never a token's text or digest;
//! `--format json` prints an array scripts parse.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use uuid::Uuid;

use super::harness::{create, liberty, list_json};
use crate::cli::harness::{prepare, run, url_of};

/// A project that does not exist is an error naming it, never an empty
/// list (which would read as "no tokens").
#[sqlx::test(migrations = false)]
async fn token_list_of_an_unknown_project_fails(_pool: PgPoolOptions, connect: PgConnectOptions) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);
    for format in ["text", "json"] {
        let output = run(
            &url,
            &["token", "list", "--project", "nope", "--format", format],
        );
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("project nope") && stderr.contains("project not found"),
            "{stderr}"
        );
    }
}

/// Only control characters are escaped: a tab or newline in a label
/// cannot split a line, and an apostrophe stays as typed.
#[sqlx::test(migrations = false)]
async fn token_list_escapes_only_control_characters(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);
    let secret = create(&url, "p1", "viewer", "it's\tsplit\nhere");
    let output = liberty(&url, &["token", "list", "--project", "p1"]);
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    assert!(!stdout.contains(&secret), "listing contains a token");
    assert_eq!(stdout.lines().count(), 1, "{stdout:?}");
    let columns: Vec<&str> = stdout.trim_end().split('\t').collect();
    assert_eq!(columns.len(), 5, "{stdout:?}");
    assert_eq!(columns[1], r"it's\tsplit\nhere", "{stdout:?}");
}

/// Every stored digest, hex-encoded: none may appear in any output.
async fn digests(pool: PgPoolOptions, connect: PgConnectOptions) -> Vec<String> {
    let db = pool.connect_with(connect).await.unwrap();
    sqlx::query_scalar("SELECT encode(token_sha256, 'hex') FROM public.robots")
        .fetch_all(&db)
        .await
        .unwrap()
}

#[sqlx::test(migrations = false)]
async fn token_list_shows_created_tokens_without_secrets(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url, &["p1", "p2"]);
    let secrets = [
        create(&url, "p1", "editor", "ci deploy"),
        create(&url, "p1", "viewer", "preview"),
        create(&url, "p2", "administrator", "other project"),
    ];
    let output = liberty(&url, &["token", "list", "--project", "p1"]);
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    let digests = digests(pool, connect).await;
    assert_eq!(digests.len(), 3);
    for secret in secrets.iter().chain(&digests) {
        assert!(
            !stdout.contains(secret.as_str()),
            "text listing contains a token or digest"
        );
    }
    let lines: Vec<Vec<&str>> = stdout
        .lines()
        .map(|line| line.split('\t').collect())
        .collect();
    assert_eq!(lines.len(), 2, "{stdout}");
    // Oldest first: id, label, role, created, last used.
    assert_eq!(lines[0][1..3], ["ci deploy", "editor"], "{stdout}");
    assert_eq!(lines[1][1..3], ["preview", "viewer"], "{stdout}");
    for line in &lines {
        assert_eq!(line.len(), 5, "{stdout}");
        line[0].parse::<Uuid>().expect("the first column is the id");
        assert!(line[3].ends_with('Z'), "created_at is RFC 3339: {stdout}");
        assert_eq!(line[4], "never", "{stdout}");
    }
    assert!(!stdout.contains("other project"), "{stdout}");
}

#[sqlx::test(migrations = false)]
async fn token_list_json_parses(pool: PgPoolOptions, connect: PgConnectOptions) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);
    let secret = create(&url, "p1", "editor", "ci");
    let tokens = list_json(&url, "p1");
    let text = serde_json::to_string(&tokens).unwrap();
    for hidden in std::iter::once(secret).chain(digests(pool, connect).await) {
        assert!(
            !text.contains(&hidden),
            "JSON listing contains a token or digest"
        );
    }
    assert_eq!(tokens.len(), 1, "{tokens:?}");
    let token = tokens[0].as_object().expect("an object per token");
    let mut keys: Vec<&str> = token.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["createdAt", "id", "label", "lastUsedAt", "role"]);
    token["id"]
        .as_str()
        .expect("a string id")
        .parse::<Uuid>()
        .expect("a UUID");
    assert_eq!(token["label"], "ci");
    assert_eq!(token["role"], "editor");
    assert!(
        token["createdAt"]
            .as_str()
            .is_some_and(|at| at.ends_with('Z'))
    );
    assert!(token["lastUsedAt"].is_null());
    // A project without tokens is an empty array, not nothing.
    prepare(&url, &["p2"]);
    assert_eq!(list_json(&url, "p2"), Vec::<serde_json::Value>::new());
}
