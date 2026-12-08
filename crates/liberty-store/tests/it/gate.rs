//! A gate inside a statement, for interleavings that wait on events, not
//! on the clock: a trigger `BEFORE INSERT` on a table waits on an
//! advisory lock this test holds while the gate is armed, so a statement
//! that inserts there stops mid-way; `pg_locks` shows when (and on which
//! backend) it waits. The test database is the test's own, so the key
//! meets no other lock; `pg_locks` lists every database's locks, so the
//! wait is looked up in this one only (other tests gate theirs at once).

use std::time::Duration;

use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection as _, PgConnection, PgPool};

/// The advisory key the gate trigger waits on.
const KEY: i64 = 0x5_7a7e;

/// A lock a statement under test can be found waiting on.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Lock {
    /// The gate's key ([`Gate::hold`]).
    Gate,
    /// Dataset `ds`'s lock, which every commit takes shared first (a test
    /// holding it in session form stops every commit there).
    Dataset(i32),
    /// Any lock backend `pid` holds (a row it wrote, its transaction).
    HeldBy(i32),
}

/// A held, armed gate on one table.
pub(crate) struct Gate {
    holder: PgConnection,
}

impl Gate {
    /// Installs the gate on `table` (a constant of the test, never input)
    /// and holds it: every insert there waits until [`Gate::disarm`] or
    /// [`Gate::open`].
    pub(crate) async fn hold(connect: &PgConnectOptions, db: &PgPool, table: &str) -> Self {
        // Only the test's constants are interpolated: no input reaches
        // the SQL.
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE TABLE gate_armed (armed bool);
             INSERT INTO gate_armed VALUES (true);
             CREATE FUNCTION gated() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN
               IF EXISTS (SELECT 1 FROM public.gate_armed) THEN
                 PERFORM pg_advisory_xact_lock_shared({KEY});
               END IF;
               RETURN NEW;
             END $$;
             CREATE TRIGGER gated BEFORE INSERT ON {table}
               FOR EACH ROW EXECUTE FUNCTION gated();"
        )))
        .execute(db)
        .await
        .unwrap();
        let mut holder = PgConnection::connect_with(connect).await.unwrap();
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(KEY)
            .execute(&mut holder)
            .await
            .unwrap();
        Self { holder }
    }

    /// The backend waiting on `lock`, once one does; `None` once
    /// `ended()` says the statement expected there finished instead.
    /// At most 10 s.
    pub(crate) async fn waiter(
        db: &PgPool,
        lock: Lock,
        mut ended: impl FnMut() -> bool,
    ) -> Option<i32> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if ended() {
                return None;
            }
            if let Some(pid) = waiting(db, lock).await {
                return Some(pid);
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "nothing waited on {lock:?}"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Later inserts pass without waiting; one waiting now still waits
    /// until [`Gate::open`] or its backend ends.
    pub(crate) async fn disarm(db: &PgPool) {
        sqlx::query("DELETE FROM gate_armed")
            .execute(db)
            .await
            .unwrap();
    }

    /// Lets every waiting insert through (the gate stays armed).
    pub(crate) async fn open(mut self) {
        sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(KEY)
            .execute(&mut self.holder)
            .await
            .unwrap();
    }
}

/// Holds dataset `ds`'s lock exclusively, in session form, on a connection
/// of its own: every commit, commit lock and thread lock of `ds` takes it
/// shared first, so each waits there until `commit_lock_timeout` refuses it.
/// Dropping the connection (or `pg_advisory_unlock`) lets them through.
pub(crate) async fn hold_dataset_lock(connect: &PgConnectOptions, ds: i32) -> PgConnection {
    let mut holder = PgConnection::connect_with(connect).await.unwrap();
    sqlx::query("SELECT pg_advisory_lock(liberty_write.dataset_lock_class(), $1)")
        .bind(ds)
        .execute(&mut holder)
        .await
        .unwrap();
    holder
}

/// A backend of this database waiting on `lock` now.
async fn waiting(db: &PgPool, lock: Lock) -> Option<i32> {
    let (dataset_class, objid, objsubid) = match lock {
        Lock::Gate => (false, KEY, 1_i16),
        Lock::Dataset(ds) => (true, i64::from(ds), 2_i16),
        Lock::HeldBy(pid) => {
            return sqlx::query_scalar(
                "SELECT pid FROM pg_stat_activity
                  WHERE datname = current_database() AND $1 = ANY (pg_blocking_pids(pid))
                  LIMIT 1",
            )
            .bind(pid)
            .fetch_optional(db)
            .await
            .unwrap();
        }
    };
    sqlx::query_scalar(
        "SELECT pid FROM pg_locks
          WHERE locktype = 'advisory' AND NOT granted
            AND database = (SELECT oid FROM pg_database WHERE datname = current_database())
            AND classid = CASE WHEN $1 THEN liberty_write.dataset_lock_class() ELSE 0 END
            AND objid = $2 AND objsubid = $3
          LIMIT 1",
    )
    .bind(dataset_class)
    .bind(objid)
    .bind(objsubid)
    .fetch_optional(db)
    .await
    .unwrap()
}

/// Terminates backend `pid` and waits until it is gone.
pub(crate) async fn terminate(db: &PgPool, pid: i32) {
    let signalled: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(pid)
        .fetch_one(db)
        .await
        .unwrap();
    assert!(signalled, "backend {pid} was not signalled");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let alive: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE pid = $1)")
                .bind(pid)
                .fetch_one(db)
                .await
                .unwrap();
        if !alive {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "backend {pid} survived its termination"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}
