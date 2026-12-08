//! What `liberty_write.commit_txn` and `sequence` refuse on their own,
//! whatever the caller planned (W4 design brief §10, D2-D5).

use sqlx::PgPool;

use super::call::{Family, Write, commit_txn, sqlstate};
use super::layout::{SYSTEM, dataset, insert};

const CREATE_A: Write<'static> = Write {
    op: "c",
    id: "a",
    expected: "",
};

/// An actions commit writes only members of the families it locks alone:
/// a write outside them would take a family lock after the others, out of
/// order, so it is refused as a malformed call (`22023`), never left to
/// deadlock and answer a conflict.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_write_outside_the_locked_families_is_refused(pool: PgPool) {
    let ds = dataset(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    let family = Family {
        bases: &["b"],
        read: &[],
    };
    let error = commit_txn(&mut conn, ds, "tx1", &family, &[CREATE_A])
        .await
        .unwrap_err();
    let db = error.as_database_error().unwrap();
    assert_eq!(db.code().as_deref(), Some("22023"), "{error}");
    assert!(
        db.message().contains("outside the locked families"),
        "{error}"
    );
    let family = Family {
        bases: &["a"],
        read: &[],
    };
    commit_txn(&mut conn, ds, "tx1", &family, &[CREATE_A])
        .await
        .unwrap();
}

/// D2: the family is re-read under its lock. A draft created after the
/// plan read the family (and so missing from `read`) fails the commit, as
/// does a member whose revision moved.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn family_changed_since_read_is_ol001(pool: PgPool) {
    let ds = dataset(&pool).await;
    let body = format!(r#"{{"_id":"drafts.a",{SYSTEM}}}"#);
    insert(&pool, ds, "drafts.a", &body).await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let unlisted = Family {
        bases: &["a"],
        read: &[],
    };
    assert_eq!(
        sqlstate(commit_txn(&mut conn, ds, "tx1", &unlisted, &[CREATE_A]).await),
        "OL001"
    );
    let moved = Family {
        bases: &["a"],
        read: &[("drafts.a", "r0")],
    };
    assert_eq!(
        sqlstate(commit_txn(&mut conn, ds, "tx1", &moved, &[CREATE_A]).await),
        "OL001"
    );
    let current = Family {
        bases: &["a"],
        read: &[("drafts.a", "r1")],
    };
    commit_txn(&mut conn, ds, "tx1", &current, &[CREATE_A])
        .await
        .unwrap();
}

/// D3: both functions need a fresh snapshot per statement.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn below_read_committed_is_refused(pool: PgPool) {
    let ds = dataset(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    sqlx::raw_sql("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *conn)
        .await
        .unwrap();
    let result = commit_txn(&mut conn, ds, "tx1", &Family::default(), &[CREATE_A]).await;
    assert_eq!(sqlstate(result), "OL901");
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
    sqlx::raw_sql("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *conn)
        .await
        .unwrap();
    let result = sqlx::query_scalar::<_, i64>("SELECT hi FROM liberty_write.sequence($1, 10)")
        .bind(ds)
        .fetch_one(&mut *conn)
        .await;
    assert_eq!(sqlstate(result), "OL901");
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
}

/// D4: a previous revision that was never sequenced here (imported, or
/// pruned by retention) does not stall the sequencer; only a predecessor
/// still waiting in `txn_pending` does.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_predecessor_outside_the_log_does_not_block_sequencing(pool: PgPool) {
    let ds = dataset(&pool).await;
    let body = format!(r#"{{"_id":"a",{SYSTEM}}}"#);
    insert(&pool, ds, "a", &body).await.unwrap();
    // A disjoint writer reuses the imported revision as its transaction
    // id. Its earlier hint is invisible to this batch, then visible next
    // cycle. A persistent last-hint cursor would lose that commit.
    let mut late = pool.begin().await.unwrap();
    let unrelated = Write {
        op: "c",
        id: "b",
        expected: "",
    };
    commit_txn(&mut late, ds, "r1", &Family::default(), &[unrelated])
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let update = Write {
        op: "u",
        id: "a",
        expected: "r1",
    };
    commit_txn(&mut conn, ds, "tx2", &Family::default(), &[update])
        .await
        .unwrap();
    let stamp = || {
        sqlx::query_as::<_, (i64, i64)>("SELECT hi, stamped FROM liberty_write.sequence($1, 10)")
            .bind(ds)
    };
    assert_eq!(stamp().fetch_one(&mut *conn).await.unwrap(), (1, 1));
    late.commit().await.unwrap();
    assert_eq!(stamp().fetch_one(&mut *conn).await.unwrap(), (2, 1));
    let order: Vec<String> =
        sqlx::query_scalar("SELECT txn_id FROM public.txn_seq WHERE dataset_id = $1 ORDER BY seq")
            .bind(ds)
            .fetch_all(&mut *conn)
            .await
            .unwrap();
    assert_eq!(order, ["tx2", "r1"]);
}

/// D5: deadlock freedom does not rest on the caller sorting its ids.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn ids_out_of_order_are_refused(pool: PgPool) {
    let ds = dataset(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    let write = |id| Write {
        op: "c",
        id,
        expected: "",
    };
    for ids in [["b", "a"], ["a", "a"]] {
        let writes = ids.map(write);
        let result = commit_txn(&mut conn, ds, "tx1", &Family::default(), &writes).await;
        assert_eq!(sqlstate(result), "22023", "{ids:?}");
    }
}

/// L1: a malformed call is a caller bug (22023), never a race. Unequal
/// family arrays, a NULL array and write arrays of different lengths are
/// refused before anything is locked or written.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn malformed_arrays_are_refused(pool: PgPool) {
    let ds = dataset(&pool).await;
    let body = format!(r#"{{"_id":"a",{SYSTEM}}}"#);
    let calls = [
        // family ids without their revisions
        ("{a}", "{a,drafts.a}", "{r1}", "{c}"),
        // no lock bases at all
        ("", "{}", "{}", "{c}"),
        // two ops for one id
        ("{}", "{}", "{}", "{c,c}"),
    ];
    for (bases, family_ids, family_revs, ops) in calls {
        let result = sqlx::query_scalar::<_, String>(
            "SELECT liberty_write.commit_txn($1, 'tx1', now(), 'u1',
                 NULLIF($2, '')::text[], $3::text[], $4::text[], $5::text[], '{a}', '{\"\"}',
                 ARRAY[now()], '{t}', ARRAY[$6::text], ARRAY[liberty_sql.shadow($6::text::jsonb)::text],
                 '[]', '{}')",
        )
        .bind(ds)
        .bind(bases)
        .bind(family_ids)
        .bind(family_revs)
        .bind(ops)
        .bind(&body)
        .fetch_one(&pool)
        .await;
        assert_eq!(
            sqlstate(result),
            "22023",
            "{bases} {family_ids} {family_revs} {ops}"
        );
    }
}
