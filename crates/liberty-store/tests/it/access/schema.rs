//! M5 access schema (`0013_access.sql`): applies on an M2+ database and
//! enforces every CHECK/UNIQUE/FK/CASCADE constraint on `users`, `roles`,
//! `memberships` and `sessions`.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection};

use crate::fixture::{assert_sqlstate, migrate_without_m5};

/// Verifies `public.users`: empty/untrimmed checks and case-insensitive
/// `users_email_lower` uniqueness.
async fn check_users(conn: &mut PgConnection) {
    sqlx::query(
        "INSERT INTO public.users (user_id, email, name, password_hash)
         VALUES ('u1', 'Alice@Example.test', 'Alice', NULL)",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    assert_sqlstate(
        sqlx::query(
            "INSERT INTO public.users (user_id, email, name)
             VALUES ('u2', 'alice@example.test', 'Other')",
        )
        .execute(&mut *conn)
        .await,
        "23505",
        "case-insensitive email duplicate",
    );
    for (id, email, reason) in [
        ("", "valid@example.test", "empty user_id"),
        ("u3", "", "empty email"),
        ("u4", " a@example.test", "leading space email"),
        ("u5", "a@example.test ", "trailing space email"),
        ("u6", "\ta@example.test", "leading tab email"),
        ("u7", "a@example.test\n", "trailing newline email"),
        ("u8", "\ra@example.test", "leading carriage-return email"),
    ] {
        assert_sqlstate(
            sqlx::query("INSERT INTO public.users (user_id, email, name) VALUES ($1, $2, 'X')")
                .bind(id)
                .bind(email)
                .execute(&mut *conn)
                .await,
            "23514",
            reason,
        );
    }
}

/// Verifies `public.roles`: empty `role_name` and `grants IS JSON ARRAY`.
async fn check_roles(conn: &mut PgConnection, project: &str) {
    assert_sqlstate(
        sqlx::query(
            "INSERT INTO public.roles (project_id, role_name, title, grants)
             VALUES ($1, '', 'Empty', '[]')",
        )
        .bind(project)
        .execute(&mut *conn)
        .await,
        "23514",
        "empty role_name",
    );
    for (name, grants, reason) in [
        ("bad_obj", "{}", "JSON object instead of array"),
        ("bad_str", "\"hello\"", "JSON string instead of array"),
        ("bad_num", "123", "JSON number instead of array"),
        ("bad_syntax", "not json", "invalid JSON text"),
    ] {
        assert_sqlstate(
            sqlx::query(
                "INSERT INTO public.roles (project_id, role_name, title, grants)
                 VALUES ($1, $2, 'Bad', $3)",
            )
            .bind(project)
            .bind(name)
            .bind(grants)
            .execute(&mut *conn)
            .await,
            "23514",
            reason,
        );
    }
}

/// Verifies `public.sessions`: `token_sha256` length = 32, uniqueness,
/// `expires_at > created_at`, and user FK.
async fn check_sessions(conn: &mut PgConnection) {
    let digest = [0xAB_u8; 32];
    let session_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO public.sessions (user_id, token_sha256, expires_at)
         VALUES ('u1', $1, now() + interval '1 day')
         RETURNING session_id",
    )
    .bind(&digest[..])
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(session_id.get_version_num(), 7, "session_id must be UUIDv7");
    assert_sqlstate(
        sqlx::query(
            "INSERT INTO public.sessions (user_id, token_sha256, expires_at)
             VALUES ('u1', $1, now() + interval '1 day')",
        )
        .bind(&digest[..])
        .execute(&mut *conn)
        .await,
        "23505",
        "duplicate token_sha256",
    );
    for (bytes, reason) in [
        (&[1_u8; 31][..], "31-byte digest"),
        (&[1_u8; 33][..], "33-byte digest"),
    ] {
        assert_sqlstate(
            sqlx::query(
                "INSERT INTO public.sessions (user_id, token_sha256, expires_at)
                 VALUES ('u1', $1, now() + interval '1 day')",
            )
            .bind(bytes)
            .execute(&mut *conn)
            .await,
            "23514",
            reason,
        );
    }
    let digest2 = [0xCD_u8; 32];
    assert_sqlstate(
        sqlx::query(
            "INSERT INTO public.sessions (user_id, token_sha256, created_at, expires_at)
             VALUES ('u1', $1, now(), now())",
        )
        .bind(&digest2[..])
        .execute(&mut *conn)
        .await,
        "23514",
        "expires_at equals created_at",
    );
    assert_sqlstate(
        sqlx::query(
            "INSERT INTO public.sessions (user_id, token_sha256, expires_at)
             VALUES ('missing-user', $1, now() + interval '1 day')",
        )
        .bind(&digest2[..])
        .execute(&mut *conn)
        .await,
        "23503",
        "session for missing user",
    );
}

/// Verifies `public.memberships` FKs and `ON DELETE CASCADE` for users and projects.
async fn check_memberships_and_cascades(conn: &mut PgConnection, project: &str) {
    assert_sqlstate(
        sqlx::query(
            "INSERT INTO public.memberships (project_id, user_id, role_name)
             VALUES ($1, 'u1', 'no-such-role')",
        )
        .bind(project)
        .execute(&mut *conn)
        .await,
        "23503",
        "membership for missing role",
    );
    sqlx::query(
        "INSERT INTO public.memberships (project_id, user_id, role_name)
         VALUES ($1, 'u1', 'editor')",
    )
    .bind(project)
    .execute(&mut *conn)
    .await
    .unwrap();

    sqlx::query("DELETE FROM public.users WHERE user_id = 'u1'")
        .execute(&mut *conn)
        .await
        .unwrap();
    for table in ["memberships", "sessions"] {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM public.{table} WHERE user_id = 'u1'"
        )))
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(count, 0, "{table} row survived user delete");
    }

    sqlx::query(
        "INSERT INTO public.users (user_id, email, name)
         VALUES ('u2', 'b@example.test', 'B')",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.memberships (project_id, user_id, role_name)
         VALUES ($1, 'u2', 'viewer')",
    )
    .bind(project)
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query("DELETE FROM public.projects WHERE project_id = $1")
        .bind(project)
        .execute(&mut *conn)
        .await
        .unwrap();
    for table in ["roles", "memberships"] {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM public.{table} WHERE project_id = $1"
        )))
        .bind(project)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(count, 0, "{table} row survived project delete");
    }
}

#[sqlx::test(migrations = false)]
async fn access_migration_applies_on_m2_database(_pool: PgPoolOptions, connect: PgConnectOptions) {
    let mut conn = PgConnection::connect_with(&connect).await.unwrap();
    migrate_without_m5(&mut conn).await;
    sqlx::query(
        "INSERT INTO public.projects (project_id, organization_id, display_name)
         VALUES ('pre-m5', 'default', 'Pre M5')",
    )
    .execute(&mut conn)
    .await
    .unwrap();

    sqlx::migrate!("./migrations").run(&mut conn).await.unwrap();

    for table in ["users", "roles", "memberships", "sessions"] {
        let exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(format!("public.{table}"))
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert!(exists, "table {table} missing");
    }

    check_users(&mut conn).await;
    check_roles(&mut conn, "pre-m5").await;
    check_sessions(&mut conn).await;
    check_memberships_and_cascades(&mut conn, "pre-m5").await;
    conn.close().await.unwrap();
}
