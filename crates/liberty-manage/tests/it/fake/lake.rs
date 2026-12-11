//! A real store per test (`#[sqlx::test]`), seeded with two
//! organizations: `acme` owns `p1` and `p2`, `rival` owns `r1`; each
//! project holds one dataset, `production`. Memberships come from
//! [`FakeMembers`], which logs every call; audit rows are read back from
//! `audit_events`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::{BoxFuture, ready};
use liberty_core::ManagementLimits;
use liberty_manage::{MembershipSource, Memberships, Principal, Service};
use liberty_store::{Store, StoreOptions};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

/// The store options of these tests: the shared test options.
pub(crate) const OPTIONS: StoreOptions = StoreOptions::TEST;

/// Each robot's memberships; logs `memberships` per call.
#[derive(Default)]
pub(crate) struct FakeMembers {
    memberships: HashMap<Principal, Memberships>,
    calls: Mutex<Vec<&'static str>>,
}

impl MembershipSource for FakeMembers {
    fn memberships<'a>(
        &'a self,
        principal: &'a Principal,
    ) -> BoxFuture<'a, liberty_manage::Result<Memberships>> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push("memberships");
        let memberships = self.memberships.get(principal).cloned();
        Box::pin(ready(Ok(memberships.unwrap_or_default())))
    }
}

/// One audit row as stored.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub(crate) struct AuditRow {
    pub(crate) actor_kind: String,
    pub(crate) actor_id: String,
    pub(crate) front_end: String,
    pub(crate) request_id: Option<String>,
    pub(crate) organization_id: Option<String>,
    pub(crate) project_id: Option<String>,
    pub(crate) command: String,
    pub(crate) target: String,
    pub(crate) outcome: String,
    pub(crate) change: Option<String>,
}

/// What the store holds after the calls.
#[derive(Debug, Default)]
pub(crate) struct Log {
    /// Calls of the membership port since the last [`Lake::log`].
    pub(crate) calls: Vec<&'static str>,
    /// Audit rows of applied changes, oldest first.
    pub(crate) committed: Vec<AuditRow>,
    /// Audit rows of denials, oldest first.
    pub(crate) denied: Vec<AuditRow>,
    /// CORS origins in the store, as `<project> <origin>`.
    pub(crate) origins: Vec<String>,
}

/// The seeded store of one test.
pub(crate) struct Lake {
    pool: PgPoolOptions,
    connect: PgConnectOptions,
    raw: PgPool,
    members: Arc<FakeMembers>,
}

impl Lake {
    /// Migrates the test database, seeds it, and gives each robot `id` its
    /// memberships.
    pub(crate) async fn new(
        pool: PgPoolOptions,
        connect: PgConnectOptions,
        members: &[(&str, Memberships)],
    ) -> Self {
        let members: Vec<_> = members
            .iter()
            .map(|(id, memberships)| (robot(id), memberships.clone()))
            .collect();
        Self::with_principals(pool, connect, &members).await
    }

    /// [`Lake::new`] for users and robots alike.
    pub(crate) async fn with_principals(
        pool: PgPoolOptions,
        connect: PgConnectOptions,
        members: &[(Principal, Memberships)],
    ) -> Self {
        let store = Store::from_pool(pool.clone().connect_lazy_with(connect.clone()), OPTIONS);
        store.unwrap().migrate().await.unwrap();
        let raw = PgPool::connect_with(connect.clone()).await.unwrap();
        for statement in SEED {
            sqlx::query(statement).execute(&raw).await.unwrap();
        }
        let mut fake = FakeMembers::default();
        for (principal, memberships) in members {
            fake.memberships
                .insert(principal.clone(), memberships.clone());
        }
        Self {
            pool,
            connect,
            raw,
            members: Arc::new(fake),
        }
    }

    /// A service with roomy quotas.
    pub(crate) fn service(&self) -> Service {
        self.service_with(ManagementLimits::DEFAULT)
    }

    /// A store over a pool of its own (each store mints one issuer).
    pub(crate) fn store(&self) -> Store {
        let pool = self.pool.clone().connect_lazy_with(self.connect.clone());
        Store::from_pool(pool, OPTIONS).unwrap()
    }

    /// A service over a store of its own.
    pub(crate) fn service_with(&self, limits: ManagementLimits) -> Service {
        let store = self.store();
        let issuer = store.manage().scope_issuer().unwrap();
        let members = Arc::clone(&self.members) as Arc<dyn MembershipSource>;
        Service::new(store.manage().clone(), issuer, members, limits)
    }

    /// Deletes the live dataset `name` of `project` and creates it again:
    /// the same id, another row.
    pub(crate) async fn recreate_dataset(&self, project: &str, name: &str) {
        sqlx::query(
            "UPDATE datasets SET deleted_at = now()
             WHERE project_id = $1 AND name = $2 AND deleted_at IS NULL",
        )
        .bind(project)
        .bind(name)
        .execute(&self.raw)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO datasets (project_id, name, acl_mode, created_by)
             VALUES ($1, $2, 'public', 'seed')",
        )
        .bind(project)
        .bind(name)
        .execute(&self.raw)
        .await
        .unwrap();
    }

    /// Makes every later `event` (`INSERT`, `UPDATE`) on `table` fail, as a
    /// crash between a command's statements would: the call's transaction
    /// must leave nothing behind.
    pub(crate) async fn fail_on(&self, event: &str, table: &str) {
        let trigger = format!(
            "CREATE OR REPLACE FUNCTION injected_failure() RETURNS trigger
               LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected failure'; END $$;
             CREATE TRIGGER injected_failure BEFORE {event} ON {table}
               FOR EACH ROW EXECUTE FUNCTION injected_failure();"
        );
        // `event` and `table` are the calling test's literals.
        let trigger = sqlx::AssertSqlSafe(trigger);
        sqlx::raw_sql(trigger).execute(&self.raw).await.unwrap();
    }

    /// The test database, for a test's own reads and setup.
    pub(crate) fn pool(&self) -> &PgPool {
        &self.raw
    }

    /// How many live datasets `project` has named `name`.
    pub(crate) async fn live_datasets(&self, project: &str, name: &str) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM datasets
             WHERE project_id = $1 AND name = $2 AND deleted_at IS NULL",
        )
        .bind(project)
        .bind(name)
        .fetch_one(&self.raw)
        .await
        .unwrap()
    }

    /// The port calls since the last call, and every audit row and origin.
    pub(crate) async fn log(&self) -> Log {
        let calls = std::mem::take(
            &mut *self
                .members
                .calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let rows: Vec<AuditRow> = sqlx::query_as(
            "SELECT actor_kind, actor_id, front_end, request_id, organization_id, project_id,
                    command, target, outcome, change::text AS change
             FROM audit_events ORDER BY event_id",
        )
        .fetch_all(&self.raw)
        .await
        .unwrap();
        let origins = sqlx::query_scalar(
            "SELECT project_id || ' ' || origin FROM cors_origins ORDER BY project_id, origin",
        )
        .fetch_all(&self.raw)
        .await
        .unwrap();
        let (committed, denied) = rows.into_iter().partition(|row| row.outcome == "applied");
        Log {
            calls,
            committed,
            denied,
            origins,
        }
    }
}

pub(crate) fn robot(id: &str) -> Principal {
    Principal::Robot(id.parse().unwrap())
}

const SEED: [&str; 3] = [
    "INSERT INTO organizations (organization_id, name) VALUES ('acme', 'Acme'), ('rival', 'Rival')",
    "INSERT INTO projects (project_id, organization_id, display_name)
     VALUES ('p1', 'acme', 'P1'), ('p2', 'acme', 'P2'), ('r1', 'rival', 'R1')",
    "INSERT INTO datasets (project_id, name, acl_mode, created_by)
     SELECT project_id, 'production', 'public', 'seed' FROM projects
     WHERE project_id IN ('p1', 'p2', 'r1')",
];
