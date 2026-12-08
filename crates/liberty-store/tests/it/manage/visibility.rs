//! The visibility rules a scope is resolved by (`manage/grants.rs`), what
//! each rule lets the organization statements see, and the scope issuer.

use liberty_core::ProjectId;
use liberty_store::{
    ManageCatalog, OrganizationStanding, ScopeGrants, ScopeIssuer, Store, StoreError, Visibility,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::tenancy::{in_organization, issuer, members, world};
use crate::fixture::{draft, store};

/// What `grants` sees: every organization of its scope with its visibility,
/// the organizations the organization list shows, and the projects.
struct Sees {
    scoped: Vec<(String, Visibility)>,
    listed: Vec<String>,
    projects: Vec<String>,
}

async fn sees(store: &Store, issuer: &ScopeIssuer, grants: ScopeGrants) -> Sees {
    let mut conn = store.manage().begin().await.unwrap();
    let scope = ManageCatalog::resolve_scope(issuer, &mut conn, &grants)
        .await
        .unwrap();
    let standing = ManageCatalog::instance_scope(issuer, &grants);
    assert_eq!(standing.is_instance(), scope.is_instance());
    assert_eq!(standing.projects().len(), 0);
    assert_eq!(standing.organizations().len(), 0);
    let not_default = |id: &str| id != "default";
    let scoped = scope
        .organizations()
        .iter()
        .filter(|o| not_default(o.id.as_str()))
        .map(|o| (o.id.as_str().to_owned(), o.visibility))
        .collect();
    let listed = ManageCatalog::organizations(&mut conn, &scope)
        .await
        .unwrap()
        .into_iter()
        .map(|o| o.id.as_str().to_owned())
        .filter(|id| not_default(id))
        .collect();
    let mut projects: Vec<String> = ManageCatalog::projects(&mut conn, &scope)
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.id.to_string())
        .collect();
    projects.sort();
    Sees {
        scoped,
        listed,
        projects,
    }
}

fn ids(projects: &[&ProjectId]) -> Vec<String> {
    let mut ids: Vec<String> = projects.iter().map(ToString::to_string).collect();
    ids.sort();
    ids
}

// unverified: fixture mgmt-visibility. Least privilege until it is
// recorded; each rule below is pinned so loosening one is a visible change.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn visibility_follows_the_grants(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let all = sees(&store, &issuer, ScopeGrants::instance()).await;
    let instance = Visibility::Instance;
    assert_eq!(all.scoped, [("a".into(), instance), ("b".into(), instance)]);
    assert_eq!(all.listed, ["a", "b"]);
    assert_eq!(
        all.projects,
        ids(&[&w.a1, &w.a2, &w.b1]),
        "an instance administrator sees everything"
    );

    let admin = members(
        vec![in_organization(&w.a, OrganizationStanding::Administrator)],
        vec![],
    );
    let admin = sees(&store, &issuer, admin).await;
    assert_eq!(admin.scoped, [("a".into(), Visibility::Administrator)]);
    assert_eq!(admin.listed, ["a"]);
    assert_eq!(
        admin.projects,
        ids(&[&w.a1, &w.a2]),
        "an administrator sees every project of it"
    );

    let member = members(
        vec![in_organization(&w.a, OrganizationStanding::Member)],
        vec![],
    );
    let member = sees(&store, &issuer, member).await;
    assert_eq!(member.scoped, [("a".into(), Visibility::Member)]);
    assert_eq!(member.listed, ["a"]);
    assert!(member.projects.is_empty(), "a plain member sees no project");

    let project_member = sees(&store, &issuer, members(vec![], vec![w.a1.clone()])).await;
    assert_eq!(
        project_member.scoped,
        [("a".into(), Visibility::ThroughProject)]
    );
    assert!(
        project_member.listed.is_empty(),
        "only its id and name: not listed"
    );
    assert_eq!(
        project_member.projects,
        ids(&[&w.a1]),
        "a project member sees no other project"
    );

    let both = members(
        vec![in_organization(&w.b, OrganizationStanding::Member)],
        vec![w.b1.clone()],
    );
    let both = sees(&store, &issuer, both).await;
    assert_eq!(
        both.scoped,
        [("b".into(), Visibility::Member)],
        "the strongest reason wins"
    );
    assert_eq!(both.projects, ids(&[&w.b1]));
}

/// A project member sees its organization's id and name, and nothing an
/// organization member sees: not its row, and it cannot create a project
/// in it.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_project_member_gets_its_organizations_name_only(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let mut tx = store.manage().begin().await.unwrap();
    let grants = members(vec![], vec![w.a1.clone()]);
    let scope = ManageCatalog::resolve_scope(&issuer, &mut tx, &grants)
        .await
        .unwrap();
    let named = ManageCatalog::organization_name(&mut tx, &scope, &w.a)
        .await
        .unwrap();
    assert_eq!((named.id, named.name.as_str()), (w.a.clone(), "a"));
    let row = ManageCatalog::organization(&mut tx, &scope, &w.a).await;
    assert!(
        matches!(row, Err(StoreError::OrganizationNotFound)),
        "{row:?}"
    );
    let created = ManageCatalog::create_project(&mut tx, &scope, &draft(&w.a, "X")).await;
    assert!(
        matches!(created, Err(StoreError::OrganizationNotFound)),
        "{created:?}"
    );
    let foreign = ManageCatalog::organization_name(&mut tx, &scope, &w.b).await;
    assert!(
        matches!(foreign, Err(StoreError::OrganizationNotFound)),
        "{foreign:?}"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_scope_names_existing_rows_only(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let unknown: ProjectId = "nosuchproject".parse().unwrap();
    let grants = members(
        vec![
            in_organization(&w.a, OrganizationStanding::Administrator),
            in_organization(&"gone".parse().unwrap(), OrganizationStanding::Member),
        ],
        vec![w.a1.clone(), unknown.clone()],
    );
    let mut conn = store.manage().begin().await.unwrap();
    let scope = ManageCatalog::resolve_scope(&issuer, &mut conn, &grants)
        .await
        .unwrap();
    assert_eq!(scope.project(&w.a2).unwrap().organization, w.a);
    assert!(!scope.holds_project(&unknown));
    assert!(!scope.holds_organization(&"gone".parse().unwrap()));
    assert!(!scope.is_instance());
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_store_issues_one_scope_issuer(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let clone = store.clone();
    assert!(store.manage().scope_issuer().is_some());
    assert!(store.manage().scope_issuer().is_none(), "a second issuer");
    assert!(
        clone.manage().scope_issuer().is_none(),
        "a clone shares the first"
    );
}
