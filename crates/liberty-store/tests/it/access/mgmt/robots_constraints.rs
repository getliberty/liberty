//! Robot and robot-membership constraint, polymorphic FK trigger and
//! cascade tests (`0024_access.sql`).

use liberty_core::{ProjectId, RobotId};
use liberty_store::{AccessError, NewProject, NewRobot, RobotResourceKind};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::pg_sha256;
use crate::fixture;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn robot_role_names_validation_and_polymorphic_fk_triggers(
    pool_opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool_opts, &connect);
    let pool = PgPool::connect_with(connect).await.unwrap();
    let p1: ProjectId = "p1".parse().unwrap();
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            p1.clone(),
            "P1".to_owned(),
        ))
        .await
        .unwrap();

    // Creating a robot managed by a non-existent project or org is refused.
    let ghost_robot: RobotId = "rob-ghost".parse().unwrap();
    let d_ghost = pg_sha256(&pool, "ghost-secret").await;
    assert!(matches!(
        store
            .access()
            .robots()
            .create(NewRobot {
                id: &ghost_robot,
                label: "Ghost Proj",
                token_sha256: &d_ghost,
                created_by: "alice",
                expires_at: None,
                managed_by_kind: RobotResourceKind::Project,
                managed_by_id: "nosuch",
            })
            .await,
        Err(AccessError::ProjectNotFound(_))
    ));
    assert!(matches!(
        store
            .access()
            .robots()
            .create(NewRobot {
                id: &ghost_robot,
                label: "Ghost Org",
                token_sha256: &d_ghost,
                created_by: "alice",
                expires_at: None,
                managed_by_kind: RobotResourceKind::Organization,
                managed_by_id: "nosuch-org",
            })
            .await,
        Err(AccessError::OrganizationNotFound(_))
    ));

    let robot_id: RobotId = "rob-check".parse().unwrap();
    let d1 = pg_sha256(&pool, "check-secret").await;
    store
        .access()
        .robots()
        .create(NewRobot {
            id: &robot_id,
            label: "Check",
            token_sha256: &d1,
            created_by: "alice",
            expires_at: None,
            managed_by_kind: RobotResourceKind::Project,
            managed_by_id: p1.as_str(),
        })
        .await
        .unwrap();

    // Rust validation rejects empty slice, empty string, and duplicates.
    let rm = store.access().robot_memberships();
    assert!(matches!(
        rm.upsert(&robot_id, RobotResourceKind::Project, p1.as_str(), &[])
            .await,
        Err(AccessError::EmptyRobotRoles)
    ));
    assert!(matches!(
        rm.upsert(&robot_id, RobotResourceKind::Project, p1.as_str(), &[""])
            .await,
        Err(AccessError::EmptyRobotRoleName)
    ));
    assert!(matches!(
        rm.upsert(
            &robot_id,
            RobotResourceKind::Project,
            p1.as_str(),
            &["editor", "editor"]
        )
        .await,
        Err(AccessError::DuplicateRobotRole(_))
    ));

    // Polymorphic FK trigger rejects non-existent project / organization targets.
    assert!(matches!(
        rm.upsert(&robot_id, RobotResourceKind::Project, "nosuch", &["editor"])
            .await,
        Err(AccessError::ProjectNotFound(_))
    ));
    assert!(matches!(
        rm.upsert(
            &robot_id,
            RobotResourceKind::Organization,
            "nosuch-org",
            &["administrator"]
        )
        .await,
        Err(AccessError::OrganizationNotFound(_))
    ));

    // Raw SQL enforces `valid_role_names` against NULLs, empties, 2D arrays, and duplicates.
    for bad_sql in [
        "INSERT INTO public.robot_memberships VALUES ($1, 'project', 'p1', ARRAY[NULL::text])",
        "INSERT INTO public.robot_memberships VALUES ($1, 'project', 'p1', ARRAY[''])",
        "INSERT INTO public.robot_memberships VALUES ($1, 'project', 'p1', ARRAY[['editor']])",
        "INSERT INTO public.robot_memberships VALUES ($1, 'project', 'p1', ARRAY['editor', 'editor'])",
    ] {
        let err = sqlx::query(bad_sql)
            .bind(robot_id.as_str())
            .execute(&pool)
            .await
            .unwrap_err();
        assert_eq!(
            err.as_database_error()
                .and_then(sqlx::error::DatabaseError::code)
                .as_deref(),
            Some("23514"),
            "{bad_sql}: {err}"
        );
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn org_delete_cascades_its_robots_and_memberships(
    pool_opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool_opts, &connect);
    let pool = PgPool::connect_with(connect).await.unwrap();
    let p1: ProjectId = "p1".parse().unwrap();
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            p1.clone(),
            "P1".to_owned(),
        ))
        .await
        .unwrap();

    // Deleting an organization cascades cleanup of its org-managed robots and
    // org-targeted memberships.
    sqlx::query("INSERT INTO public.organizations (organization_id, name) VALUES ('temporg', 'T')")
        .execute(&pool)
        .await
        .unwrap();
    let org_rob: RobotId = "rob-temporg".parse().unwrap();
    let d_org = pg_sha256(&pool, "temporg-secret").await;
    store
        .access()
        .robots()
        .create(NewRobot {
            id: &org_rob,
            label: "Org Robot",
            token_sha256: &d_org,
            created_by: "alice",
            expires_at: None,
            managed_by_kind: RobotResourceKind::Organization,
            managed_by_id: "temporg",
        })
        .await
        .unwrap();
    store
        .access()
        .robot_memberships()
        .upsert(
            &org_rob,
            RobotResourceKind::Organization,
            "temporg",
            &["administrator"],
        )
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.organizations WHERE organization_id = 'temporg'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        store
            .access()
            .robots()
            .find_by_id(&org_rob)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        store
            .access()
            .robot_memberships()
            .list_for_resource(RobotResourceKind::Organization, "temporg")
            .await
            .unwrap(),
        []
    );
}
