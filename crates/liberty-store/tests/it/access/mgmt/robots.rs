//! Robot and robot membership tests (`public.robots`, `public.robot_memberships`,
//! `0024_access.sql`).

use liberty_core::{ProjectId, RobotId, Timestamp};
use liberty_store::{
    NewProject, NewRobot, PresentedPrincipal, ResolvedPrincipal, RobotResourceKind,
};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::pg_sha256;
use crate::fixture;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn robots_and_memberships_crud_rotation_expiry_and_cascade(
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

    let robot_id: RobotId = "rob-ci".parse().unwrap();
    let d1 = pg_sha256(&pool, "secret-v1").await;
    let d2 = pg_sha256(&pool, "secret-v2").await;
    let t_before = Timestamp::from_micros(1_000_000).unwrap();
    let t_exp = Timestamp::from_micros(2_000_000).unwrap();

    let created = store
        .access()
        .robots()
        .create(NewRobot {
            id: &robot_id,
            label: "CI Deploy",
            token_sha256: &d1,
            created_by: "alice",
            expires_at: Some(t_exp),
            managed_by_kind: RobotResourceKind::Project,
            managed_by_id: p1.as_str(),
        })
        .await
        .unwrap();
    assert_eq!(created.id, robot_id);
    assert_eq!(created.expires_at, Some(t_exp));

    // Active lookup respects `expires_at`.
    assert!(
        store
            .access()
            .robots()
            .find_active_by_digest(&d1, t_before)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .access()
            .robots()
            .find_active_by_digest(&d1, t_exp)
            .await
            .unwrap()
            .is_none()
    );

    // Unified principal lookup resolves unexpired robot and rejects expired.
    assert_eq!(
        store
            .access()
            .find_principal_by_token_digest(&d1, t_before)
            .await
            .unwrap(),
        Some(PresentedPrincipal {
            principal: ResolvedPrincipal::Robot(robot_id.clone()),
            bound_project: None,
        })
    );
    assert_eq!(
        store
            .access()
            .find_principal_by_token_digest(&d1, t_exp)
            .await
            .unwrap(),
        None
    );

    // Digest rotation swaps old digest out immediately.
    assert!(
        store
            .access()
            .robots()
            .rotate_digest(&robot_id, &d2)
            .await
            .unwrap()
    );
    assert!(
        store
            .access()
            .robots()
            .find_by_digest(&d1)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .access()
            .robots()
            .find_by_digest(&d2)
            .await
            .unwrap()
            .is_some()
    );

    store
        .access()
        .robot_memberships()
        .upsert(
            &robot_id,
            RobotResourceKind::Project,
            p1.as_str(),
            &["editor", "viewer"],
        )
        .await
        .unwrap();

    let resolved = store
        .access()
        .resolve_robot_memberships(&robot_id)
        .await
        .unwrap();
    assert_eq!(resolved.projects.len(), 1);
    assert_eq!(resolved.projects[0].project, p1);
    assert_eq!(resolved.projects[0].role_names, ["editor", "viewer"]);

    // Deleting the managing project cascades cleanup of the robot.
    sqlx::query("DELETE FROM public.projects WHERE project_id = $1")
        .bind(p1.as_str())
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        store
            .access()
            .robots()
            .find_by_id(&robot_id)
            .await
            .unwrap()
            .is_none()
    );
}
