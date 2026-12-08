//! Query-plan (`EXPLAIN (ANALYZE, BUFFERS)`) verification for the single-query
//! session authentication hot path `Sessions::find_active_by_digest`.

use liberty_core::{ProjectId, Timestamp, UserId};
use liberty_store::{NewProject, NewSession, NewUser};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use time::{Duration, OffsetDateTime};

use crate::fixture;

fn uid(id: &str) -> UserId {
    id.parse().unwrap()
}

fn pid(id: &str) -> ProjectId {
    id.parse().unwrap()
}

fn ts_offset(secs: i64) -> Timestamp {
    Timestamp::try_from(OffsetDateTime::now_utc() + Duration::seconds(secs)).unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn find_active_by_digest_uses_index_lookups(pool: PgPoolOptions, connect: PgConnectOptions) {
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
        let id = uid(&format!("u-{i:04}"));
        let email = format!("u{i:04}@example.test");
        store
            .access()
            .users()
            .create(NewUser {
                id: &id,
                email: &email,
                name: "User",
                password_hash: None,
            })
            .await
            .unwrap();
        store
            .access()
            .memberships()
            .upsert(&p1, &id, "editor")
            .await
            .unwrap();
        let mut digest = [0_u8; 32];
        digest[..4].copy_from_slice(&i.to_be_bytes());
        if i == 123 {
            target_digest = digest;
        }
        store
            .access()
            .sessions()
            .create(NewSession {
                user: &id,
                token_sha256: &digest,
                expires_at: ts_offset(3600),
            })
            .await
            .unwrap();
    }

    let raw = PgPoolOptions::new().connect_with(connect).await.unwrap();
    sqlx::query("ANALYZE public.users, public.memberships, public.sessions")
        .execute(&raw)
        .await
        .unwrap();

    // Disable sequential scans in this transaction so Postgres proves every
    // table in the single-query hot path resolves via its index even on a
    // small test table.
    let mut tx = raw.begin().await.unwrap();
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(&mut *tx)
        .await
        .unwrap();
    // The shape of the hot path: the one live-session rule
    // (`liberty_sql.live_session`, migration 0123) inlined, plus the
    // membership probe and the binding.
    let sql = "EXPLAIN (ANALYZE, BUFFERS)
         SELECT s.session_id, s.user_id, s.created_at, s.expires_at,
                s.email, s.name, m.role_name
         FROM liberty_sql.live_session($1, $2) s
         LEFT JOIN public.memberships m
           ON m.user_id = s.user_id
          AND m.project_id = $3
         WHERE s.bound_project_id IS NULL OR s.bound_project_id = $3";
    let plan_lines: Vec<String> = sqlx::query_scalar(sql)
        .bind(&target_digest[..])
        .bind(OffsetDateTime::now_utc())
        .bind(Some(p1.as_str()))
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    let null_plan_lines: Vec<String> = sqlx::query_scalar(sql)
        .bind(&target_digest[..])
        .bind(OffsetDateTime::now_utc())
        .bind(Option::<&str>::None)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    let plan = plan_lines.join("\n");
    assert!(
        plan.contains("sessions_token_sha256_key"),
        "expected sessions_token_sha256_key index scan, got:\n{plan}"
    );
    assert!(
        plan.contains("users_pkey"),
        "expected users_pkey index scan, got:\n{plan}"
    );
    assert!(
        plan.contains("memberships_pkey") || plan.contains("memberships_user"),
        "expected memberships index scan, got:\n{plan}"
    );
    assert!(
        !plan.contains("Seq Scan") && !plan.contains("Function Scan"),
        "unexpected Seq Scan or uninlined function in find_active_by_digest plan:\n{plan}"
    );

    // Global host ($3 = NULL) also avoids sequential scans.
    let null_plan = null_plan_lines.join("\n");
    assert!(
        null_plan.contains("sessions_token_sha256_key"),
        "expected sessions_token_sha256_key index scan with $3 = NULL, got:\n{null_plan}"
    );
    assert!(
        null_plan.contains("users_pkey"),
        "expected users_pkey index scan with $3 = NULL, got:\n{null_plan}"
    );
    assert!(
        !null_plan.contains("Seq Scan"),
        "unexpected Seq Scan with $3 = NULL:\n{null_plan}"
    );
}
