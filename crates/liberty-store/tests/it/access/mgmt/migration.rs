//! Upgrade test for `0024_access.sql`: existing M2 `project_tokens` rows
//! survive intact as `robots` + `robot_memberships`, `project_tokens` is
//! dropped, and `Catalog::tokens()` finds them identically.

use liberty_core::{ProjectId, RobotId, Timestamp};
use liberty_store::RobotResourceKind;
use sqlx::migrate::{Migrate as _, Migrator};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection};
use uuid::Uuid;

use crate::fixture;

const ACCESS_MIGRATION: i64 = 24;

async fn migrate_before_access(conn: &mut PgConnection) {
    let migrator: Migrator = sqlx::migrate!("./migrations");
    conn.ensure_migrations_table(migrator.table_name.as_ref())
        .await
        .unwrap();
    for migration in migrator.iter().filter(|m| m.version < ACCESS_MIGRATION) {
        conn.apply(migrator.table_name.as_ref(), migration)
            .await
            .unwrap();
    }
}

#[sqlx::test(migrations = false)]
async fn m2_tokens_survive_as_robots(pool: PgPoolOptions, connect: PgConnectOptions) {
    let mut conn = PgConnection::connect_with(&connect).await.unwrap();
    migrate_before_access(&mut conn).await;

    sqlx::query(
        "INSERT INTO public.projects (project_id, organization_id, display_name)
         VALUES ('p1', 'default', 'P1'), ('p2', 'default', 'P2')",
    )
    .execute(&mut conn)
    .await
    .unwrap();

    let token_id = Uuid::now_v7();
    let secret = "legacy-m2-token-0123456789abcdefghijklmnopqrstuvwxyz0123456789ab";
    let digest_bytes: Vec<u8> = sqlx::query_scalar("SELECT sha256(convert_to($1, 'UTF8'))")
        .bind(secret)
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let digest: [u8; 32] = digest_bytes.try_into().unwrap();

    sqlx::query(
        "INSERT INTO public.project_tokens (
           token_id, project_id, label, role, token_sha256, last_used_at
         )
         VALUES ($1, 'p1', 'legacy-ci', 'editor', $2, now() - interval '5 minutes')",
    )
    .bind(token_id)
    .bind(&digest[..])
    .execute(&mut conn)
    .await
    .unwrap();

    // Run 0024_access.sql (and any later migrations).
    sqlx::migrate!("./migrations").run(&mut conn).await.unwrap();

    // `project_tokens` table is gone.
    let legacy_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.project_tokens') IS NOT NULL")
            .fetch_one(&mut conn)
            .await
            .unwrap();
    assert!(!legacy_exists, "public.project_tokens must be dropped");
    conn.close().await.unwrap();

    let store = fixture::store(pool, &connect);
    let p1: ProjectId = "p1".parse().unwrap();
    let p2: ProjectId = "p2".parse().unwrap();
    let robot_id: RobotId = token_id.to_string().parse().unwrap();

    // Robot row preserved with exact id, label, created_by, managed_by, and last_used_at.
    let robot = store
        .access()
        .robots()
        .find_by_id(&robot_id)
        .await
        .unwrap()
        .expect("migrated robot must exist");
    assert_eq!(robot.label, "legacy-ci");
    assert_eq!(robot.created_by, "<system>");
    assert_eq!(robot.managed_by_kind, RobotResourceKind::Project);
    assert_eq!(robot.managed_by_id, "p1");
    assert!(robot.expires_at.is_none());
    assert!(robot.last_used_at.is_some());

    // Membership row preserved.
    let memberships = store
        .access()
        .robot_memberships()
        .list_for_robot(&robot_id)
        .await
        .unwrap();
    assert_eq!(memberships.len(), 1);
    assert_eq!(memberships[0].resource_type, RobotResourceKind::Project);
    assert_eq!(memberships[0].resource_id, "p1");
    assert_eq!(memberships[0].role_names, ["editor"]);

    // `Catalog::tokens()` finds it on `p1` and refuses it on `p2`.
    let now = Timestamp::from_micros(2_000_000_000_000_000).unwrap();
    let found = store
        .catalog()
        .tokens()
        .find_for_project(&digest, &p1, now)
        .await
        .unwrap()
        .expect("migrated token must authenticate on p1");
    assert_eq!(found.id, robot_id);
    assert_eq!(found.roles, ["editor"]);
    assert!(
        store
            .catalog()
            .tokens()
            .find_for_project(&digest, &p2, now)
            .await
            .unwrap()
            .is_none()
    );
}
