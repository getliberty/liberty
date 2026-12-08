//! Calls `liberty_write.commit_txn` the way the writer does, for the SQL
//! tests: one body per document, its shadow computed by the SQL mirror.

use sqlx::PgConnection;

/// The timestamps every body carries (its `_rev` is the transaction id,
/// as the writer stores it).
const TIMES: &str = r#""_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-01T00:00:00Z""#;

/// One document write: `op` is `c` (create), `u` (update) or `d` (delete);
/// `expected` is the current `_rev` (`""` for a create).
pub(crate) struct Write<'a> {
    pub(crate) op: &'a str,
    pub(crate) id: &'a str,
    pub(crate) expected: &'a str,
}

/// A family to lock: its base ids, and every member the plan read with its
/// `_rev` (re-checked under the lock).
#[derive(Default)]
pub(crate) struct Family<'a> {
    pub(crate) bases: &'a [&'a str],
    pub(crate) read: &'a [(&'a str, &'a str)],
}

/// Commits `writes` as transaction `txn` of dataset `ds`.
pub(crate) async fn commit_txn(
    conn: &mut PgConnection,
    ds: i32,
    txn: &str,
    family: &Family<'_>,
    writes: &[Write<'_>],
) -> Result<String, sqlx::Error> {
    let bodies: Vec<String> = writes
        .iter()
        .map(|w| format!(r#"{{"_id":"{}","_type":"t","_rev":"{txn}",{TIMES}}}"#, w.id))
        .collect();
    sqlx::query_scalar(
        "SELECT liberty_write.commit_txn($1, $2, now(), 'u1', $3, $4, $5, $6, $7, $8,
             array_fill(now(), ARRAY[cardinality($7::text[])]),
             array_fill('t'::text, ARRAY[cardinality($7::text[])]), $9,
             ARRAY(SELECT liberty_sql.shadow(b::jsonb)::text FROM unnest($9::text[]) AS b),
             '[]', '{}')",
    )
    .bind(ds)
    .bind(txn)
    .bind(family.bases)
    .bind(family.read.iter().map(|(id, _)| *id).collect::<Vec<_>>())
    .bind(family.read.iter().map(|(_, rev)| *rev).collect::<Vec<_>>())
    .bind(writes.iter().map(|w| w.op).collect::<Vec<_>>())
    .bind(writes.iter().map(|w| w.id).collect::<Vec<_>>())
    .bind(writes.iter().map(|w| w.expected).collect::<Vec<_>>())
    .bind(&bodies)
    .fetch_one(conn)
    .await
}

/// The SQLSTATE of a failed call.
pub(crate) fn sqlstate<T: std::fmt::Debug>(result: Result<T, sqlx::Error>) -> String {
    let error = result.unwrap_err();
    let db = error
        .as_database_error()
        .unwrap_or_else(|| panic!("{error}"));
    db.code()
        .expect("a database error carries a SQLSTATE")
        .into_owned()
}
