//! The tenant-scoped management catalog (`Store::manage`): project
//! creation inside an organization, one transaction per call, dataset
//! tombstones, and the world the visibility tests share. Isolation across
//! tenants for every command is `liberty-manage`'s
//! `tenant_isolation_holds_for_every_command`.

use liberty_core::{AclMode, OrganizationId, ProjectId};
use liberty_store::{
    ManageCatalog, NewDataset, OrganizationGrant, OrganizationStanding, ScopeGrants, ScopeIssuer,
    Store, StoreError, TenantScope,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgConnection, PgPool};

use crate::fixture::{draft, scope, store};

async fn organization(pool: &PgPool, id: &str) -> OrganizationId {
    sqlx::query("INSERT INTO organizations (organization_id, name) VALUES ($1, $1)")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    id.parse().unwrap()
}

/// The store's one scope issuer.
pub(crate) fn issuer(store: &Store) -> ScopeIssuer {
    store.manage().scope_issuer().unwrap()
}

pub(crate) async fn instance(issuer: &ScopeIssuer, conn: &mut PgConnection) -> TenantScope {
    ManageCatalog::resolve_scope(issuer, conn, &ScopeGrants::instance())
        .await
        .unwrap()
}

/// Organizations `a` (projects `a1`, `a2`) and `b` (project `b1`).
pub(super) struct World {
    pub(super) a: OrganizationId,
    pub(super) b: OrganizationId,
    pub(super) a1: ProjectId,
    pub(super) a2: ProjectId,
    pub(super) b1: ProjectId,
}

pub(super) async fn world(
    store: &Store,
    issuer: &ScopeIssuer,
    connect: &PgConnectOptions,
) -> World {
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    let (a, b) = (organization(&raw, "a").await, organization(&raw, "b").await);
    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(issuer, &mut tx).await;
    let mut create = async |org: &OrganizationId| {
        ManageCatalog::create_project(&mut tx, &all, &draft(org, "P"))
            .await
            .unwrap()
            .id
    };
    let (a1, a2, b1) = (create(&a).await, create(&a).await, create(&b).await);
    tx.commit().await.unwrap();
    World { a, b, a1, a2, b1 }
}

pub(super) fn in_organization(
    organization: &OrganizationId,
    standing: OrganizationStanding,
) -> OrganizationGrant {
    OrganizationGrant {
        organization: organization.clone(),
        standing,
    }
}

pub(super) fn members(
    organizations: Vec<OrganizationGrant>,
    projects: Vec<ProjectId>,
) -> ScopeGrants {
    ScopeGrants {
        instance: false,
        organizations,
        projects,
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_project_without_an_organization_is_refused(pool: PgPool) {
    let insert = sqlx::query("INSERT INTO projects (project_id, display_name) VALUES ('p1', 'P')")
        .execute(&pool)
        .await;
    assert!(insert.is_err(), "the column default `default` is gone");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn project_ids_are_sanity_shaped(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let mut tx = store.manage().begin().await.unwrap();
    let scope = instance(&issuer, &mut tx).await;
    let org: OrganizationId = "default".parse().unwrap();
    let mut ids = Vec::new();
    for n in 0..32 {
        let project =
            ManageCatalog::create_project(&mut tx, &scope, &draft(&org, &format!("P{n}")))
                .await
                .unwrap();
        assert_eq!(project.organization, org);
        assert_eq!(project.display_name, format!("P{n}"));
        let id = project.id.to_string();
        assert!(
            id.len() == 8 && id.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9')),
            "{id}"
        );
        ids.push(id);
    }
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 32);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_call_commits_or_rolls_back_as_one(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    let created = ManageCatalog::create_project(&mut tx, &all, &draft(&w.a, "Gone"))
        .await
        .unwrap();
    drop(tx);
    let mut conn = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut conn).await;
    assert!(
        !all.holds_project(&created.id),
        "dropped without commit: rolled back"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_project_is_created_only_in_an_organization_of_the_scope(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let grants = members(
        vec![in_organization(&w.a, OrganizationStanding::Administrator)],
        vec![],
    );
    let mut tx = store.manage().begin().await.unwrap();
    let scope = ManageCatalog::resolve_scope(&issuer, &mut tx, &grants)
        .await
        .unwrap();
    assert!(
        ManageCatalog::create_project(&mut tx, &scope, &draft(&w.a, "M"))
            .await
            .is_ok()
    );
    let refused = ManageCatalog::create_project(&mut tx, &scope, &draft(&w.b, "T")).await;
    assert!(
        matches!(refused, Err(StoreError::OrganizationNotFound)),
        "{refused:?}"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn dataset_name_reusable_after_tombstone_purge(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    let d1 = scope(w.a1.as_ref(), "d1");
    ManageCatalog::create_dataset(&mut tx, &all, &NewDataset::new(&d1, AclMode::Public, "u1"))
        .await
        .unwrap();
    ManageCatalog::delete_dataset(&mut tx, &all, &d1)
        .await
        .unwrap();
    let again = ManageCatalog::delete_dataset(&mut tx, &all, &d1).await;
    assert!(
        matches!(again, Err(StoreError::DatasetNotFound(_))),
        "{again:?}"
    );
    assert_eq!(
        ManageCatalog::datasets(&mut tx, &all, &w.a1).await.unwrap(),
        []
    );
    let recreated =
        ManageCatalog::create_dataset(&mut tx, &all, &NewDataset::new(&d1, AclMode::Private, "u2"))
            .await
            .unwrap();
    assert_eq!(recreated.acl_mode, AclMode::Private);
    let listed = ManageCatalog::datasets(&mut tx, &all, &w.a1).await.unwrap();
    assert_eq!(listed, [recreated]);
    let duplicate =
        ManageCatalog::create_dataset(&mut tx, &all, &NewDataset::new(&d1, AclMode::Public, "u3"))
            .await;
    assert!(
        matches!(duplicate, Err(StoreError::DatasetExists(_))),
        "{duplicate:?}"
    );
}

/// An issuance already holding the session FK wins the lock. A revoker must
/// see that new row in a fresh statement, even though its call started earlier.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn local_session_revocation_waits_for_inflight_issuance(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use crate::gate::{Gate, Lock};
    let store = store(pool.clone(), &connect);
    let db = pool.connect_with(connect).await.unwrap();
    let issuer = issuer(&store);
    let user = "operator".parse().unwrap();
    sqlx::query("INSERT INTO public.users (user_id,name,email) VALUES ('operator','Operator','operator@example.test')")
        .execute(&db).await.unwrap();
    let mut tx = store.manage().begin().await.unwrap();
    let scoped = ManageCatalog::resolve_scope(&issuer, &mut tx, &members(vec![], vec![]))
        .await
        .unwrap();
    assert_eq!(
        ManageCatalog::lock_session_owner(&mut tx, &scoped, &user)
            .await
            .unwrap(),
        None
    );
    assert!(
        ManageCatalog::revoke_user_sessions(&mut tx, &scoped, &user)
            .await
            .is_err()
    );
    let all = instance(&issuer, &mut tx).await;
    let mut login = db.begin().await.unwrap();
    let holder: i32 = sqlx::query_scalar(
        "INSERT INTO public.sessions(user_id, token_sha256, expires_at)
         VALUES ($1, $2, now() + interval '1 day') RETURNING pg_backend_pid()",
    )
    .bind(user.as_str())
    .bind([5_u8; 32].as_slice())
    .fetch_one(&mut *login)
    .await
    .unwrap();
    let revoke = tokio::spawn(async move {
        assert!(
            ManageCatalog::lock_session_owner(&mut tx, &all, &user)
                .await
                .unwrap()
                .is_some()
        );
        let count = ManageCatalog::revoke_user_sessions(&mut tx, &all, &user)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        count
    });
    let waiter = Gate::waiter(&db, Lock::HeldBy(holder), || revoke.is_finished()).await;
    login.commit().await.unwrap();
    assert_eq!(revoke.await.unwrap(), 1);
    assert!(
        waiter.is_some(),
        "account lock must wait for session issuance"
    );
}
