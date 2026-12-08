//! The `documents` layout of the M2 write path ("L-text-shadow", migration
//! 0007): text bodies, the shadow and the checks that need no parse, and
//! the scan for what only a parse finds, each on a fresh database
//! (`#[sqlx::test]`). The upgrade of a populated database is `upgrade`.

use sqlx::PgPool;

/// A project and dataset to hang documents on; returns the dataset id.
pub(crate) async fn dataset(pool: &PgPool) -> i32 {
    sqlx::query(
        "INSERT INTO projects (project_id, organization_id, display_name)
         VALUES ('p1', 'default', 'P1')",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO datasets (project_id, name, acl_mode, created_by)
         VALUES ('p1', 'd1', 'public', 'u1') RETURNING dataset_id",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Inserts `body` as document `id` the way the writer stores it: `type`,
/// `rev` and the shadow taken from the body (`liberty_sql.shadow`).
pub(crate) async fn insert(
    pool: &PgPool,
    ds: i32,
    id: &str,
    body: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO documents (dataset_id, id, type, rev, body, idx, created_at, updated_at)
         VALUES ($1, $2, $3::jsonb ->> '_type', $3::jsonb ->> '_rev', $3,
                 liberty_sql.shadow($3::jsonb), now(), now())",
    )
    .bind(ds)
    .bind(id)
    .bind(body)
    .execute(pool)
    .await
    .map(|_| ())
}

fn violated_constraint(result: Result<(), sqlx::Error>) -> String {
    let error = result.unwrap_err();
    let db = error
        .as_database_error()
        .unwrap_or_else(|| panic!("{error}"));
    db.constraint()
        .expect("a check violation names its constraint")
        .to_owned()
}

/// The system fields every stored body holds.
pub(crate) const SYSTEM: &str = r#""_type":"t","_rev":"r1","_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-01T00:00:00Z""#;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn shadow_check_rejects_missing_or_non_string_timestamps(pool: PgPool) {
    let ds = dataset(&pool).await;
    let body =
        r#"{"_id":"a","_type":"t","_rev":"r1","_createdAt":"2026-01-01T00:00:00Z","_updatedAt":5}"#;
    assert_eq!(
        violated_constraint(insert(&pool, ds, "a", body).await),
        "shadow_timestamps_are_strings"
    );
    // A missing field is rejected too (a CHECK passes on NULL otherwise).
    let missing = r#"{"_id":"a","_type":"t","_rev":"r1","_createdAt":"2026-01-01T00:00:00Z"}"#;
    assert_eq!(
        violated_constraint(insert(&pool, ds, "a", missing).await),
        "shadow_timestamps_are_strings"
    );
}

/// Bodies, mutations and effects are stored as text, never `jsonb` (key
/// order, duplicate keys) and not as `json` either (L-text-shadow: no parse
/// on write).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn body_column_is_not_jsonb(pool: PgPool) {
    let columns: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT c.relname::text, a.attname::text, format_type(a.atttypid, a.atttypmod)
         FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid
         WHERE (c.relname, a.attname) IN (('documents', 'body'), ('txn_log', 'mutations'),
                                          ('txn_log', 'effects'))
         ORDER BY 1, 2",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let text = |table: &str, column: &str| (table.to_owned(), column.to_owned(), "text".to_owned());
    assert_eq!(
        columns,
        [
            text("documents", "body"),
            text("txn_log", "effects"),
            text("txn_log", "mutations"),
        ]
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn body_key_order_and_text_round_trip(pool: PgPool) {
    let ds = dataset(&pool).await;
    let body = format!(
        r#"{{"_id":"drafts.a",{SYSTEM},"zeta":1.50,"alpha":{{"y":[3,1],"b":null}},"mid":"é😀"}}"#
    );
    insert(&pool, ds, "drafts.a", &body).await.unwrap();
    let (stored, as_jsonb, base_id, variant): (String, String, String, String) = sqlx::query_as(
        "SELECT body::text, doc::text, base_id, variant FROM documents WHERE dataset_id = $1",
    )
    .bind(ds)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored, body, "the stored body is the text as written");
    assert_ne!(as_jsonb, body, "jsonb reorders keys: why the body is text");
    assert_eq!((base_id.as_str(), variant.as_str()), ("a", "drafts"));
}

/// A body with a `\u0000` escape cannot become `jsonb`, so every statement
/// touching `doc` on its row would fail: the check refuses it without a
/// parse (audit `pg/body-nul-guard`). An escaped backslash followed by the
/// text `u0000` is an ordinary string.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn body_rejects_nul_escapes(pool: PgPool) {
    let ds = dataset(&pool).await;
    // JSON text `\u0000` and `x\\\u0000` (an escaped backslash, then the
    // escape): both hold NUL.
    for (id, value) in [("a", r"\u0000"), ("b", r"x\\\u0000")] {
        let body = format!(r#"{{"_id":"{id}",{SYSTEM},"v":"{value}"}}"#);
        assert_eq!(
            violated_constraint(insert_unparsed(&pool, ds, id, &body).await),
            "body_has_no_nul_escape",
            "{body}"
        );
    }
    // JSON text `\\u0000`: a backslash, then `u0000`.
    let body = format!(r#"{{"_id":"c",{SYSTEM},"v":"\\u0000"}}"#);
    insert(&pool, ds, "c", &body).await.unwrap();
}

/// Inserts `body` without casting it to `jsonb` in SQL, as the writer does
/// (its shadow is computed in Rust).
async fn insert_unparsed(pool: &PgPool, ds: i32, id: &str, body: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO documents (dataset_id, id, type, rev, body, idx, created_at, updated_at)
           VALUES ($1, $2, 't', 'r1', $3,
                   '{"_createdAt": "2026-01-01T00:00:00Z", "_updatedAt": "2026-01-01T00:00:00Z"}',
                   now(), now())"#,
    )
    .bind(ds)
    .bind(id)
    .bind(body)
    .execute(pool)
    .await
    .map(|_| ())
}

/// M3: a body that is not an object is refused without a parse.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn body_is_an_object(pool: PgPool) {
    let ds = dataset(&pool).await;
    for body in ["[1,2]", r#""{}""#, " {}"] {
        assert_eq!(
            violated_constraint(insert_unparsed(&pool, ds, "a", body).await),
            "body_is_an_object",
            "{body}"
        );
    }
}

/// M3: what only a parse finds (a body that is not JSON, or whose `_id`,
/// `_type`, `_rev` or shadow disagree with its row) is listed by
/// `liberty_write.inconsistent_documents`, and a consistent row is not.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn inconsistent_documents_are_found(pool: PgPool) {
    let ds = dataset(&pool).await;
    let good = format!(r#"{{"_id":"a",{SYSTEM}}}"#);
    insert(&pool, ds, "a", &good).await.unwrap();
    insert_unparsed(&pool, ds, "b", r#"{"a":}"#).await.unwrap();
    let other_id = format!(r#"{{"_id":"x",{SYSTEM}}}"#);
    insert_unparsed(&pool, ds, "c", &other_id).await.unwrap();
    let other_rev = good
        .replace(r#""_id":"a""#, r#""_id":"d""#)
        .replace("r1", "r2");
    insert_unparsed(&pool, ds, "d", &other_rev).await.unwrap();
    let found: Vec<String> = sqlx::query_scalar("SELECT liberty_write.inconsistent_documents($1)")
        .bind(ds)
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(found, ["b", "c", "d"]);
}
