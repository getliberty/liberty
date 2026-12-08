//! Shared setup of the store tests: a store over the `#[sqlx::test]`
//! database, and a project with one dataset to hang documents on.

use std::convert::Infallible;
use std::sync::Arc;

use liberty_core::OrganizationId;
use liberty_core::{AclMode, DatasetScope};
use liberty_groq::parse;
use liberty_store::{
    DatasetHandle, DocumentBody, NewProject, ProjectDraft, ReadAccess, ReadGrant, Store,
    StoreOptions,
};
use sqlx::PgConnection;
use sqlx::migrate::Migrate as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

/// Expand the SQL and checksums once for the integration binary. `SQLx` still
/// applies these migrations to a fresh database for every test.
pub(crate) static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// The store options of these tests: the shared test options.
pub(crate) const OPTIONS: StoreOptions = StoreOptions::TEST;

/// A store over a fresh pool on the test database (`from_pool` refuses a
/// pool that already holds connections).
pub(crate) fn store(pool: PgPoolOptions, connect: &PgConnectOptions) -> Store {
    Store::from_pool(pool.connect_lazy_with(connect.clone()), OPTIONS).unwrap()
}

/// A project named `name` in `organization`, with no first member.
pub(crate) const fn draft<'a>(organization: &'a OrganizationId, name: &'a str) -> ProjectDraft<'a> {
    ProjectDraft {
        organization,
        display_name: name,
        first_member: None,
        first_cors_origin: None,
    }
}

/// The policy of an anonymous caller (`liberty_auth::read_access`).
pub(crate) fn anonymous(acl: AclMode) -> ReadAccess {
    match acl {
        AclMode::Public => ReadAccess::PublicRootIds,
        AclMode::Private | AclMode::Custom => ReadAccess::Nothing,
    }
}

/// `project.dataset`.
pub(crate) fn scope(project: &str, dataset: &str) -> DatasetScope {
    DatasetScope {
        project: project.parse().unwrap(),
        dataset: dataset.parse().unwrap(),
    }
}

/// Creates project `p1` and its dataset `d1` with `acl`.
pub(crate) async fn dataset(store: &Store, acl: AclMode) -> DatasetHandle {
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            "p1".parse().unwrap(),
            "P1".to_owned(),
        ))
        .await
        .unwrap();
    let scope = scope("p1", "d1");
    store
        .catalog()
        .create_dataset(&scope, acl, None, "u1")
        .await
        .unwrap();
    store.dataset(&scope).await.unwrap()
}

/// A document body from JSON text.
pub(crate) fn body(text: &str) -> DocumentBody {
    DocumentBody::from_json(text.to_owned()).unwrap()
}

/// `{"_id": id, "_type": "t"}` plus `extra` fields (`,"k":v…`).
pub(crate) fn doc(id: &str, extra: &str) -> DocumentBody {
    body(&format!(r#"{{"_id":"{id}","_type":"t"{extra}}}"#))
}

/// An import source of bodies that cannot fail.
pub(crate) fn source(docs: Vec<DocumentBody>) -> Vec<Result<DocumentBody, Infallible>> {
    docs.into_iter().map(Ok).collect()
}

/// Asserts that `result` failed with PostgreSQL SQLSTATE `expected`.
pub(crate) fn assert_sqlstate<T>(result: Result<T, sqlx::Error>, expected: &str, context: &str) {
    let error = result
        .err()
        .unwrap_or_else(|| panic!("{context}: expected {expected}"));
    let db = error
        .as_database_error()
        .unwrap_or_else(|| panic!("{context}: non-database error {error}"));
    assert_eq!(db.code().as_deref(), Some(expected), "{context}: {error}");
}

/// Apply all migrations independent of the M5 block, leaving an M2/M4/MGMT-base
/// database ready for M5 and migrations depending on its users and roles
/// (`0107`, `0108`, `0113_access_requests`, `0114_access_generation`,
/// `0116_membership_lock_order`, `0119_robot_token_access_generation`,
/// `0120_invitation_inviter_kind`, `0121_session_bound_project`,
/// `0123_live_session`, `0125_live_robot`, `0130_instance_admin_invitations`).
pub(crate) async fn migrate_without_m5(conn: &mut PgConnection) {
    let migrator = &MIGRATOR;
    conn.ensure_migrations_table(migrator.table_name.as_ref())
        .await
        .unwrap();
    for migration in migrator.iter().filter(|m| {
        !matches!(
            m.version,
            10..=19 | 24..=39 | 107..=108 | 113..=114 | 116 | 119..=121 | 123 | 125 | 130
        )
    }) {
        conn.apply(migrator.table_name.as_ref(), migration)
            .await
            .unwrap();
    }
}

/// A compiled body filter shared by read and write grant tests.
pub(crate) fn filter_grant(filter: &str) -> ReadGrant {
    let query = Arc::new(parse(filter).unwrap());
    ReadGrant::from_compiled(
        None,
        false,
        vec![(filter.to_owned(), query)],
        liberty_groq::Caller::default(),
    )
}
