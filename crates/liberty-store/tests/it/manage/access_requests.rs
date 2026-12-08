//! Access requests (`0113_access_requests.sql`): the bounds the table holds
//! (the same numbers as `ManagementLimits`), one pending request per user,
//! project and type, renewal of a stale one, and the requester's standing.

use std::time::Duration;

use liberty_core::{AccessRequestId, ManagementLimits, ProjectId, UserId};
use liberty_store::{
    AccessRequestCreation, AccessRequestDraft, AccessRequestKind, AccessRequestStanding,
    ManageCatalog,
};
use sqlx::{PgConnection, PgPool};

const LIFETIME: Duration = Duration::from_hours(14 * 24);

async fn seed(pool: &PgPool) {
    for statement in [
        "INSERT INTO projects (project_id, organization_id, display_name) VALUES ('p1', 'default', 'P1')",
        "INSERT INTO users (user_id, email, name) VALUES ('ann', 'ann@example.test', 'Ann')",
    ] {
        sqlx::query(statement).execute(pool).await.unwrap();
    }
}

fn ids() -> (ProjectId, UserId) {
    ("p1".parse().unwrap(), "ann".parse().unwrap())
}

async fn create(
    conn: &mut PgConnection,
    id: &str,
    note: Option<&str>,
    url: Option<&str>,
) -> Result<AccessRequestCreation, liberty_store::StoreError> {
    let (project, user) = ids();
    let id: AccessRequestId = id.parse().unwrap();
    let draft = AccessRequestDraft {
        id: &id,
        project: &project,
        user: &user,
        kind: AccessRequestKind::Access,
        requested_role: None,
        note,
        request_url: url,
        lifetime: LIFETIME,
    };
    ManageCatalog::create_access_request(conn, draft).await
}

async fn standing(conn: &mut PgConnection) -> AccessRequestStanding {
    let (project, user) = ids();
    let kind = AccessRequestKind::Access;
    ManageCatalog::access_request_standing(conn, &user, &project, kind, LIFETIME)
        .await
        .unwrap()
        .unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn access_requests_bound_note_and_url_as_the_limits_say(pool: PgPool) {
    seed(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    let note = "é".repeat(ManagementLimits::MAX_ACCESS_REQUEST_NOTE_CHARS);
    let url = "u".repeat(ManagementLimits::MAX_ACCESS_REQUEST_URL_BYTES);
    let longer_note = format!("{note}x");
    let longer_url = format!("{url}x");
    for (note, url) in [
        (Some(longer_note.as_str()), None),
        (None, Some(longer_url.as_str())),
    ] {
        assert!(create(&mut conn, "r0", note, url).await.is_err());
    }
    let created = create(&mut conn, "r1", Some(&note), Some(&url))
        .await
        .unwrap();
    assert!(
        matches!(created, AccessRequestCreation::Created(_)),
        "{created:?}"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn access_requests_keep_one_pending_and_renew_a_stale_one(pool: PgPool) {
    seed(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(standing(&mut conn).await.pending_total, 0);
    let AccessRequestCreation::Created(first) = create(&mut conn, "r1", None, None).await.unwrap()
    else {
        panic!("created");
    };
    let live = standing(&mut conn).await;
    assert!(live.pending && !live.declined && !live.member);
    assert_eq!(live.pending_total, 1);
    let again = create(&mut conn, "r2", None, None).await.unwrap();
    assert_eq!(again, AccessRequestCreation::PendingExists);

    sqlx::query("UPDATE access_requests SET created_at = now() - interval '15 days'")
        .execute(&pool)
        .await
        .unwrap();
    let stale = standing(&mut conn).await;
    assert!(!stale.pending && stale.pending_total == 0, "{stale:?}");
    let AccessRequestCreation::Created(renewed) =
        create(&mut conn, "r3", None, None).await.unwrap()
    else {
        panic!("renewed");
    };
    assert_eq!(renewed.id.as_str(), "r3");
    assert!(renewed.created_at > first.created_at);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM access_requests")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 1, "the stale request was renewed in place");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn access_requests_standing_sees_members_and_unknown_projects(pool: PgPool) {
    seed(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    let user: UserId = "ann".parse().unwrap();
    let absent: ProjectId = "absent".parse().unwrap();
    let kind = AccessRequestKind::Access;
    let none = ManageCatalog::access_request_standing(&mut conn, &user, &absent, kind, LIFETIME)
        .await
        .unwrap();
    assert_eq!(none, None);
    sqlx::query(
        "INSERT INTO memberships (project_id, user_id, role_name) VALUES ('p1', 'ann', 'viewer')",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(standing(&mut conn).await.member);
    assert!(
        ManageCatalog::lock_requester(&mut conn, &user)
            .await
            .unwrap()
    );
    sqlx::query("UPDATE users SET disabled_at = now()")
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        !ManageCatalog::lock_requester(&mut conn, &user)
            .await
            .unwrap()
    );
}
