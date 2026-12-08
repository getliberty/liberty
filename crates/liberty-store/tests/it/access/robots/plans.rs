//! Query-plan (`EXPLAIN (ANALYZE, BUFFERS)`) verification for the robot-token
//! authentication paths reading through `liberty_sql.live_robot` (migration
//! `0125_live_robot`): proves PostgreSQL inlines the function (no `Function
//! Scan`, no `Seq Scan`) and uses `robots_token_sha256_key` and
//! `robot_memberships_pkey`. Human review: auth.

use liberty_core::{ProjectId, RobotId, Timestamp, UserId};
use liberty_store::{NewProject, NewRobot, NewSession, NewUser, RobotResourceKind};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use time::{Duration, OffsetDateTime};

use crate::fixture;

fn rid(id: &str) -> RobotId {
    id.parse().unwrap()
}

fn pid(id: &str) -> ProjectId {
    id.parse().unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn live_robot_lookups_inline_and_use_index_probes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool, &connect);
    let p1 = pid("p1");
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            p1.clone(),
            "P1".to_owned(),
        ))
        .await
        .unwrap();

    let mut target_digest = [0_u8; 32];
    for i in 0..200_u32 {
        let id = rid(&format!("rob-{i:04}"));
        let mut digest = [0_u8; 32];
        digest[..4].copy_from_slice(&i.to_be_bytes());
        digest[4] = 0x77;
        if i == 123 {
            target_digest = digest;
        }
        store
            .access()
            .robots()
            .create(NewRobot {
                id: &id,
                label: "CI",
                token_sha256: &digest,
                created_by: "admin",
                expires_at: None,
                managed_by_kind: RobotResourceKind::Project,
                managed_by_id: p1.as_str(),
            })
            .await
            .unwrap();
        store
            .access()
            .robot_memberships()
            .upsert(&id, RobotResourceKind::Project, p1.as_str(), &["editor"])
            .await
            .unwrap();
    }

    // Seed sessions so Postgres also proves `sessions_token_sha256_key` in the
    // management UNION ALL plan alongside `robots_token_sha256_key`.
    let uid: UserId = "u-plan".parse().unwrap();
    store
        .access()
        .users()
        .create(NewUser {
            id: &uid,
            email: "u-plan@example.test",
            name: "Plan User",
            password_hash: None,
        })
        .await
        .unwrap();
    let expires_at = Timestamp::try_from(OffsetDateTime::now_utc() + Duration::hours(1)).unwrap();
    for i in 0..50_u32 {
        let mut digest = [0_u8; 32];
        digest[..4].copy_from_slice(&i.to_be_bytes());
        digest[4] = 0x88;
        store
            .access()
            .sessions()
            .create(NewSession {
                user: &uid,
                token_sha256: &digest,
                expires_at,
            })
            .await
            .unwrap();
    }

    let raw = PgPoolOptions::new().connect_with(connect).await.unwrap();
    sqlx::query("ANALYZE public.robots, public.robot_memberships, public.sessions, public.users")
        .execute(&raw)
        .await
        .unwrap();

    let mut tx = raw.begin().await.unwrap();
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(&mut *tx)
        .await
        .unwrap();

    // 1. Data-plane lookup (`Tokens::find_for_project`).
    let data_sql = "EXPLAIN (ANALYZE, BUFFERS)
         SELECT r.robot_id, r.label, r.expires_at, pm.role_names
         FROM liberty_sql.live_robot($1, $3) r
         JOIN public.robot_memberships pm
           ON pm.robot_id = r.robot_id
          AND pm.resource_type = 'project'
          AND pm.resource_id = $2";
    let data_plan = sqlx::query_scalar::<_, String>(data_sql)
        .bind(&target_digest[..])
        .bind(p1.as_str())
        .bind(OffsetDateTime::now_utc())
        .fetch_all(&mut *tx)
        .await
        .unwrap()
        .join("\n");

    // 2. Management lookup (`AccessCatalog::find_principal_by_token_digest`).
    let mgmt_sql = "EXPLAIN (ANALYZE, BUFFERS)
         SELECT kind, principal_id, bound_project_id
         FROM (
           SELECT 'user' AS kind, s.user_id AS principal_id, s.bound_project_id
           FROM liberty_sql.live_session($1, $2) s
           UNION ALL
           SELECT 'robot' AS kind, r.robot_id AS principal_id, NULL::text
           FROM liberty_sql.live_robot($1, $2) r
         ) matched
         LIMIT 1";
    let mgmt_plan = sqlx::query_scalar::<_, String>(mgmt_sql)
        .bind(&target_digest[..])
        .bind(OffsetDateTime::now_utc())
        .fetch_all(&mut *tx)
        .await
        .unwrap()
        .join("\n");

    // 3. Direct active robot lookup (`Robots::find_active_by_digest`).
    let active_sql = "EXPLAIN (ANALYZE, BUFFERS)
         SELECT r.robot_id, r.label, r.created_by, r.created_at, r.expires_at,
                r.last_used_at, r.managed_by_kind, r.managed_by_id
         FROM liberty_sql.live_robot($1, $2) r";
    let active_plan = sqlx::query_scalar::<_, String>(active_sql)
        .bind(&target_digest[..])
        .bind(OffsetDateTime::now_utc())
        .fetch_all(&mut *tx)
        .await
        .unwrap()
        .join("\n");

    tx.rollback().await.unwrap();

    assert!(
        data_plan.contains("robots_token_sha256_key"),
        "expected robots_token_sha256_key index scan, got:\n{data_plan}"
    );
    assert!(
        data_plan.contains("robot_memberships_pkey")
            || data_plan.contains("robot_memberships_resource"),
        "expected robot_memberships index scan, got:\n{data_plan}"
    );
    assert!(
        !data_plan.contains("Seq Scan") && !data_plan.contains("Function Scan"),
        "unexpected Seq Scan or uninlined function in data-plane robot plan:\n{data_plan}"
    );

    assert!(
        mgmt_plan.contains("robots_token_sha256_key"),
        "expected robots_token_sha256_key in management plan, got:\n{mgmt_plan}"
    );
    assert!(
        mgmt_plan.contains("sessions_token_sha256_key"),
        "expected sessions_token_sha256_key in management plan, got:\n{mgmt_plan}"
    );
    assert!(
        !mgmt_plan.contains("Seq Scan") && !mgmt_plan.contains("Function Scan"),
        "unexpected Seq Scan or uninlined function in management plan:\n{mgmt_plan}"
    );

    assert!(
        active_plan.contains("robots_token_sha256_key"),
        "expected robots_token_sha256_key in active robot plan, got:\n{active_plan}"
    );
    assert!(
        !active_plan.contains("Seq Scan") && !active_plan.contains("Function Scan"),
        "unexpected Seq Scan or uninlined function in active robot plan:\n{active_plan}"
    );
}
