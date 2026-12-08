//! `projects.access_generation` (migration 0114): every statement that
//! changes who holds a role in a project moves it, through the triggers,
//! whoever writes (member statements, seeding, cascades); a robot
//! membership of an organization moves every project of it. Read back with
//! `Catalog::access_generations`. Human review: auth (revocation).

use liberty_core::ProjectId;
use liberty_store::{NewProject, NewUser, Store};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture;

fn pid(id: &str) -> ProjectId {
    id.parse().unwrap()
}

/// The stored generations of `p1` and `p2` (a deleted one is left out).
async fn generations(store: &Store) -> Vec<(String, i64)> {
    let mut rows = store
        .catalog()
        .access_generations(&[pid("p1"), pid("p2")])
        .await
        .unwrap();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.into_iter()
        .map(|(project, generation)| (project.to_string(), generation.get()))
        .collect()
}

async fn run(pool: &PgPool, statement: &'static str) {
    sqlx::query(statement).execute(pool).await.unwrap();
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn access_generation_moves_with_every_membership_change(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool.clone(), &connect);
    let db = pool.connect_with(connect).await.unwrap();
    for project in ["p1", "p2"] {
        let new = NewProject::in_default_organization(pid(project), project.to_owned());
        store.catalog().upsert_project(&new).await.unwrap();
    }
    let ann = "ann".parse().unwrap();
    let user = NewUser {
        id: &ann,
        email: "ann@example.test",
        name: "Ann",
        password_hash: None,
    };
    store.access().users().create(user).await.unwrap();
    assert_eq!(
        generations(&store).await,
        [("p1".into(), 0), ("p2".into(), 0)]
    );

    let memberships = store.access().memberships();
    memberships
        .upsert(&pid("p1"), &ann, "viewer")
        .await
        .unwrap();
    let joined = generations(&store).await;
    assert!(joined[0].1 > 0 && joined[1].1 == 0, "{joined:?}");
    run(&db, "UPDATE memberships SET role_name = 'editor'").await;
    let changed = generations(&store).await;
    assert!(changed[0].1 > joined[0].1, "{changed:?}");
    run(
        &db,
        "UPDATE memberships SET role_name = role_name WHERE false",
    )
    .await;
    assert_eq!(generations(&store).await, changed, "no row, no move");

    // An organization's robot moves every project of the organization.
    run(
        &db,
        "INSERT INTO robots (robot_id, label, token_sha256, created_by, managed_by_kind, managed_by_id)
         VALUES ('r-org', 'org', sha256('r-org'), 'seed', 'organization', 'default')",
    )
    .await;
    run(
        &db,
        "INSERT INTO robot_memberships VALUES ('r-org', 'organization', 'default', ARRAY['editor'])",
    )
    .await;
    let robot = generations(&store).await;
    assert!(robot[0].1 > changed[0].1 && robot[1].1 > 0, "{robot:?}");
    // Deleting the robot removes its membership by cascade: a move too.
    run(&db, "DELETE FROM robots WHERE robot_id = 'r-org'").await;
    let deleted = generations(&store).await;
    assert!(deleted[1].1 > robot[1].1, "{deleted:?}");

    // A deleted user's memberships go by cascade, and a deleted project
    // takes its own along without failing.
    run(&db, "DELETE FROM users WHERE user_id = 'ann'").await;
    let gone = generations(&store).await;
    assert!(gone[0].1 > deleted[0].1, "{gone:?}");
    run(&db, "DELETE FROM projects WHERE project_id = 'p1'").await;
    let left = generations(&store).await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].0, "p2");
}

/// Migration 0119: a robot whose token digest changes moves every project
/// it holds a role in (an organization's robot: every project of it), so a
/// listener opened with the old token is checked again; an update that
/// keeps the digest (`last_used_at`) moves nothing. A TRUNCATE of a table
/// of who may authenticate moves every project.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn access_generation_moves_with_a_rotated_robot_token_and_a_truncate(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool.clone(), &connect);
    let db = pool.connect_with(connect).await.unwrap();
    for project in ["p1", "p2"] {
        let new = NewProject::in_default_organization(pid(project), project.to_owned());
        store.catalog().upsert_project(&new).await.unwrap();
    }
    run(
        &db,
        "INSERT INTO robots (robot_id, label, token_sha256, created_by, managed_by_kind, managed_by_id)
         VALUES ('r-p1', 'p1', sha256('r-p1'), 'seed', 'project', 'p1'),
                ('r-org', 'org', sha256('r-org'), 'seed', 'organization', 'default')",
    )
    .await;
    run(
        &db,
        "INSERT INTO robot_memberships VALUES ('r-p1', 'project', 'p1', ARRAY['editor'])",
    )
    .await;
    let before = generations(&store).await;

    run(&db, "UPDATE robots SET last_used_at = now()").await;
    assert_eq!(generations(&store).await, before, "same digest, no move");
    run(
        &db,
        "UPDATE robots SET token_sha256 = sha256('r-p1 rotated') WHERE robot_id = 'r-p1'",
    )
    .await;
    let rotated = generations(&store).await;
    assert!(rotated[0].1 > before[0].1, "{rotated:?}");
    assert_eq!(rotated[1].1, before[1].1, "{rotated:?}");

    run(
        &db,
        "INSERT INTO robot_memberships VALUES ('r-org', 'organization', 'default', ARRAY['viewer'])",
    )
    .await;
    let joined = generations(&store).await;
    run(
        &db,
        "UPDATE robots SET token_sha256 = sha256('r-org rotated') WHERE robot_id = 'r-org'",
    )
    .await;
    let org = generations(&store).await;
    assert!(org[0].1 > joined[0].1 && org[1].1 > joined[1].1, "{org:?}");

    for table in ["memberships", "robot_memberships", "sessions"] {
        let before = generations(&store).await;
        let truncate = format!("TRUNCATE {table}");
        sqlx::raw_sql(sqlx::AssertSqlSafe(truncate))
            .execute(&db)
            .await
            .unwrap();
        let after = generations(&store).await;
        assert!(
            after[0].1 > before[0].1 && after[1].1 > before[1].1,
            "TRUNCATE {table}: {after:?}"
        );
    }
}
