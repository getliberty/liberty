//! Tenant isolation over every catalog command: a principal of organization
//! A (administrator, plain member, or member of one project) naming ids its
//! grants do not show gets `NotFound` (from the target check and from the
//! store statement), nothing changes, and every list as A holds only what
//! the visibility rules show. Human review: tenancy.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use liberty_core::ProjectId;
use liberty_manage::{Target, TargetLevel, catalog};
use liberty_store::{ManageCatalog, Store, StoreError, StoreOptions, TenantScope};
use proptest::test_runner::{Config, TestRunner};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::runtime::Handle;

use super::cases::{Names, cases};
use super::world::{Project, World, build, snapshot, world_spec};

fn level(target: &Target) -> TargetLevel {
    match target {
        Target::Instance => TargetLevel::Instance,
        Target::Organization(_) => TargetLevel::Organization,
        Target::Project(_) => TargetLevel::Project,
        Target::Dataset(_) => TargetLevel::Dataset,
    }
}

/// A project with one of everything, for checking targets without a
/// database.
fn sample() -> Project {
    Project {
        organization: "o".parse().unwrap(),
        id: "p".parse().unwrap(),
        datasets: vec!["d".parse().unwrap()],
        origins: vec![1.try_into().unwrap()],
        apis: vec![("d".parse().unwrap(), "t".parse().unwrap())],
        hooks: vec!["h".parse().unwrap()],
    }
}

#[test]
fn every_command_has_a_tenancy_case() {
    let cases = cases();
    let names: BTreeSet<&str> = cases.iter().map(|case| case.name).collect();
    assert_eq!(
        names.len(),
        cases.len(),
        "two tenancy cases share a command"
    );
    for entry in catalog() {
        let name = entry.name().as_str();
        let case = cases
            .iter()
            .find(|case| case.name == name)
            .unwrap_or_else(|| {
                panic!("{name} has no tenancy case: add one to tests/it/tenancy/cases.rs")
            });
        let named = match case.names {
            Names::Instance => TargetLevel::Instance,
            Names::Tenant(target) => level(&target(&sample())),
        };
        assert_eq!(
            named,
            entry.target_level(),
            "{name}'s case names another level"
        );
    }
    assert_eq!(
        cases.len(),
        catalog().len(),
        "a tenancy case names no command"
    );
}

fn is_not_found(result: &Result<(), StoreError>) -> bool {
    matches!(
        result,
        Err(StoreError::OrganizationNotFound
            | StoreError::ProjectNotFound
            | StoreError::DatasetNotFound(_)
            | StoreError::CorsOriginNotFound
            | StoreError::GraphqlApiNotFound)
    )
}

/// Whether A's principal should be admitted to `target` (the oracle: the
/// world's expected visibility, not the scope under test).
fn should_admit(world: &World, target: &Target) -> bool {
    match target {
        Target::Instance => true,
        Target::Organization(id) => world.member_organizations.contains(id),
        Target::Project(id) => world.visible_projects.contains(id),
        Target::Dataset(dataset) => world.visible_projects.contains(&dataset.project),
    }
}

/// Every command run by A's principal is admitted exactly where the
/// visibility rules show its target; elsewhere it answers `NotFound`, from
/// the target check and from the store statement, and changes nothing.
async fn foreign_targets_are_not_found(
    store: &Store,
    pool: &PgPool,
    world: &World,
    scope: &TenantScope,
) {
    let before = snapshot(pool).await;
    for case in cases() {
        let Names::Tenant(target) = case.names else {
            continue;
        };
        for project in &world.projects {
            let named = target(project);
            let admit = should_admit(world, &named);
            let admitted = named.resolve_in(scope);
            assert_eq!(admitted.is_ok(), admit, "{}: {named:?}", case.name);
            if let Ok(at) = admitted {
                assert_eq!(
                    at.organization.map(|o| &o.id),
                    Some(&project.organization),
                    "{}: an admitted target sits in its organization",
                    case.name
                );
                let in_project = matches!(named, Target::Project(_) | Target::Dataset(_));
                assert_eq!(at.project.map(|p| &p.id), in_project.then_some(&project.id));
            }
            let Some(probe) = case.store.filter(|_| !admit) else {
                continue;
            };
            let mut tx = store.manage().begin().await.unwrap();
            let result = probe(&mut tx, scope, project).await;
            tx.commit().await.unwrap();
            assert!(
                is_not_found(&result),
                "{} on {}: {result:?}",
                case.name,
                project.id
            );
        }
    }
    let (own, theirs): (Vec<&Project>, Vec<&Project>) = world
        .projects
        .iter()
        .partition(|p| world.visible_projects.contains(&p.id));
    let mut tx = store.manage().begin().await.unwrap();
    for own in &own {
        for theirs in &theirs {
            let result =
                ManageCatalog::delete_cors_origin(&mut tx, scope, &own.id, theirs.origins[0]).await;
            assert!(
                matches!(result, Err(StoreError::CorsOriginNotFound)),
                "{result:?}"
            );
            let hook = &theirs.hooks[0];
            let found = ManageCatalog::webhook(&mut tx, scope, &own.id, hook).await;
            assert!(matches!(found, Ok(None)), "{found:?}");
            let deleted = ManageCatalog::delete_webhook(&mut tx, scope, &own.id, hook).await;
            assert!(matches!(deleted, Ok(false)), "{deleted:?}");
        }
    }
    tx.commit().await.unwrap();
    assert_eq!(
        snapshot(pool).await,
        before,
        "a foreign command changed something"
    );
}

/// Every list as A's principal holds exactly what the rules show.
async fn lists_hold_only_the_scope(store: &Store, world: &World, scope: &TenantScope) {
    let mut tx = store.manage().begin().await.unwrap();
    let organizations: Vec<_> = ManageCatalog::organizations(&mut tx, scope)
        .await
        .unwrap()
        .into_iter()
        .map(|o| o.id)
        .collect();
    assert_eq!(organizations, world.member_organizations);
    let listed: BTreeSet<ProjectId> = ManageCatalog::projects(&mut tx, scope)
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(listed, world.visible_projects.iter().cloned().collect());
    let visible = world
        .projects
        .iter()
        .filter(|p| world.visible_projects.contains(&p.id));
    for project in visible {
        let datasets: Vec<_> = ManageCatalog::datasets(&mut tx, scope, &project.id)
            .await
            .unwrap()
            .into_iter()
            .map(|d| d.name)
            .collect();
        let mut expected = project.datasets.clone();
        expected.sort();
        assert_eq!(datasets, expected);
        let origins: Vec<_> = ManageCatalog::cors_origins(&mut tx, scope, &project.id)
            .await
            .unwrap()
            .into_iter()
            .map(|o| o.id)
            .collect();
        assert_eq!(origins, project.origins);
        let hooks: Vec<_> = ManageCatalog::webhooks(&mut tx, scope, &project.id)
            .await
            .unwrap()
            .into_iter()
            .map(|hook| hook.id)
            .collect();
        assert_eq!(hooks, project.hooks);
        let apis: BTreeSet<_> = ManageCatalog::graphql_apis(&mut tx, scope, &project.id)
            .await
            .unwrap()
            .into_iter()
            .map(|a| (a.dataset, a.tag))
            .collect();
        assert_eq!(apis, project.apis.iter().cloned().collect());
    }
}

#[sqlx::test(migrations = false)]
async fn tenant_isolation_holds_for_every_command(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store =
        Store::from_pool(pool.connect_lazy_with(connect.clone()), StoreOptions::TEST).unwrap();
    store.migrate().await.unwrap();
    let raw = PgPool::connect_with(connect).await.unwrap();
    let issuer = store.manage().scope_issuer().unwrap();
    let runtime = Handle::current();
    let case = Arc::new(AtomicUsize::new(0));
    tokio::task::spawn_blocking(move || {
        let config = Config {
            cases: 16,
            failure_persistence: None,
            ..Config::default()
        };
        let outcome = TestRunner::new(config).run(&world_spec(), |spec| {
            let n = case.fetch_add(1, Ordering::Relaxed);
            runtime.block_on(async {
                let world = build(&store, &issuer, n, &spec).await;
                let mut tx = store.manage().begin().await.unwrap();
                let scope = ManageCatalog::resolve_scope(&issuer, &mut tx, &world.grants)
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
                foreign_targets_are_not_found(&store, &raw, &world, &scope).await;
                lists_hold_only_the_scope(&store, &world, &scope).await;
            });
            Ok(())
        });
        if let Err(error) = outcome {
            panic!("{error}");
        }
    })
    .await
    .unwrap();
}
