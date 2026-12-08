//! The lock registry against PostgreSQL (`liberty_store::LockClass`,
//! migration 0104): the classes Rust and SQL agree on, and family locks
//! taken in one global order by `liberty_write.take_family_locks` whatever
//! order a caller names them in (audit rows `store/lock-class-registry`,
//! `store/lock-order-sql-copies`).

use std::collections::BTreeMap;
use std::sync::Arc;

use liberty_store::LockClass;
use sqlx::{AssertSqlSafe, PgConnection, PgPool};
use tokio::sync::Barrier;

use super::layout::dataset;

/// Takes the family locks of `lock_bases` alone and of `ids` (by base id)
/// and `extra_shared` shared, as every Rust lock taker does.
async fn take_family_locks(
    conn: &mut PgConnection,
    ds: i32,
    lock_bases: &[String],
    ids: &[String],
    extra_shared: &[String],
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT liberty_write.take_family_locks($1, $2, $3, $4)")
        .bind(ds)
        .bind(lock_bases)
        .bind(ids)
        .bind(extra_shared)
        .execute(conn)
        .await
        .map(drop)
}

/// One round: begins, waits for the other session, takes its locks, commits.
async fn round(
    conn: &mut PgConnection,
    start: &Barrier,
    ds: i32,
    locks: &(Vec<String>, Vec<String>, Vec<String>),
) -> Result<(), sqlx::Error> {
    sqlx::raw_sql("BEGIN").execute(&mut *conn).await?;
    start.wait().await;
    let taken = take_family_locks(&mut *conn, ds, &locks.0, &locks.1, &locks.2).await;
    sqlx::raw_sql(if taken.is_ok() { "COMMIT" } else { "ROLLBACK" })
        .execute(&mut *conn)
        .await?;
    taken
}

/// Two sessions name the same 64 families in opposite orders, each holding
/// one half alone and wanting the other half shared (through `p_ids` on one
/// side, `p_extra_shared` on the other). Taken in the order named, they
/// would deadlock (`40P01`); taken in key order, one waits for the other.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn lock_order_is_independent_of_scan_order(pool: PgPool) {
    let ds = dataset(&pool).await;
    let families: Vec<String> = (0..64).map(|n| format!("family-{n}")).collect();
    let (low, high) = families.split_at(32);
    let reversed = |half: &[String]| half.iter().rev().cloned().collect::<Vec<_>>();
    let drafts: Vec<String> = high.iter().map(|base| format!("drafts.{base}")).collect();
    let first = (low.to_vec(), drafts, Vec::new());
    let second = (reversed(high), Vec::new(), reversed(low));
    let start = Arc::new(Barrier::new(2));
    let mut a = pool.acquire().await.unwrap();
    let mut b = pool.acquire().await.unwrap();
    for _ in 0..200 {
        let (left, right) = tokio::join!(
            round(&mut a, &start, ds, &first),
            round(&mut b, &start, ds, &second),
        );
        left.unwrap();
        right.unwrap();
    }
}

/// A family named both in `p_lock_bases` and through `p_ids` is held alone
/// (one lock per key, the strongest mode asked for); the others shared.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_family_is_locked_once_in_its_strongest_mode(pool: PgPool) {
    let ds = dataset(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    sqlx::raw_sql("BEGIN").execute(&mut *conn).await.unwrap();
    let bases = ["a".to_owned()];
    let ids = ["drafts.a".to_owned(), "b".to_owned()];
    let extra = ["_.releases.r1".to_owned()];
    take_family_locks(&mut conn, ds, &bases, &ids, &extra)
        .await
        .unwrap();
    let modes: Vec<(String, String)> = sqlx::query_as(
        "SELECT f.base, l.mode
           FROM unnest(ARRAY['a', 'b', '_.releases.r1']) AS f(base)
           JOIN pg_locks l
             ON l.locktype = 'advisory' AND l.objsubid = 1 AND l.pid = pg_backend_pid()
            AND (l.classid::bigint << 32) | l.objid::bigint
              = liberty_write.family_lock_key($1, f.base)
          ORDER BY f.base COLLATE \"C\"",
    )
    .bind(ds)
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    let (alone, shared) = ("ExclusiveLock".to_owned(), "ShareLock".to_owned());
    let expected = [
        ("_.releases.r1".to_owned(), shared.clone()),
        ("a".to_owned(), alone),
        ("b".to_owned(), shared),
    ];
    assert_eq!(modes, expected);
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
}

/// Every `liberty_write.*_lock_class()` function is a [`LockClass`] and
/// returns its id, and every class SQL takes has its function: two
/// subsystems cannot share a class unnoticed (SQL structure rule 7).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn lock_class_values_match_sql(pool: PgPool) {
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT p.proname::text
           FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
          WHERE n.nspname = 'liberty_write' AND p.proname LIKE '%\\_lock\\_class'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let mut sql = BTreeMap::new();
    for name in names {
        let id: i32 = sqlx::query_scalar(AssertSqlSafe(format!("SELECT liberty_write.{name}()")))
            .fetch_one(&pool)
            .await
            .unwrap();
        sql.insert(name, id);
    }
    let rust: BTreeMap<String, i32> = LockClass::ALL
        .iter()
        .filter_map(|class| Some((class.sql_function()?.to_owned(), class.id())))
        .collect();
    assert_eq!(sql, rust);
}

/// SQL takes two-key locks through registered class functions. The only
/// single-key calls use the family loop's ordered key. Check the generated
/// schema so a new migration cannot introduce an unregistered caller.
#[test]
fn schema_advisory_locks_use_registered_keys() {
    let schema = include_str!("../../../schema/current.sql").to_ascii_lowercase();
    let mut calls = 0;
    for section in schema.split("create or replace function ") {
        let name = section.split('(').next().unwrap();
        for (at, _) in section
            .match_indices("pg_advisory")
            .chain(section.match_indices("pg_try_advisory"))
        {
            calls += 1;
            let (call, arguments) = section[at..].split_once('(').unwrap();
            // The one `try`: `sequence_led` only observes contention
            // before `sequence` waits for the same lock (migration 0124).
            assert!(
                matches!(
                    (call.trim(), name),
                    ("pg_advisory_xact_lock" | "pg_advisory_xact_lock_shared", _)
                        | ("pg_try_advisory_xact_lock", "liberty_write.sequence_led")
                ),
                "{name}: {call}"
            );
            let key = arguments.trim_start();
            match name {
                "liberty_write.take_family_locks" => assert!(key.starts_with("v_key.k)")),
                "liberty_write.take_commit_locks"
                | "liberty_write.take_collab_thread_lock"
                | "liberty_write.sequence"
                | "liberty_write.sequence_led"
                | "liberty_write.purge_dataset_rows"
                | "liberty_write.dataset_has_no_rows" => assert!(
                    LockClass::ALL
                        .iter()
                        .filter_map(|class| class.sql_function())
                        .any(|class| key.starts_with(&format!("liberty_write.{class}(),"))),
                    "{name}: unregistered class in {}",
                    key.lines().next().unwrap()
                ),
                _ => panic!("unregistered advisory lock in {name}"),
            }
        }
    }
    assert!(calls > 0, "schema contains no advisory locks");
}
