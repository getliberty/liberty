//! `liberty member add|remove` run `member.add` and `member.remove`
//! through the binary: audited, confirmed by the typed id, and never
//! leaving a project without a direct administrator.

use std::process::Output;

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{prepare, run, url_of};

fn member(url: &str, args: &[&str]) -> Output {
    let mut all = vec!["member"];
    all.extend_from_slice(args);
    run(url, &all, None)
}

async fn role_of(db: &sqlx::PgPool, user: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT role_name FROM public.memberships WHERE project_id = 'p1' AND user_id = $1",
    )
    .bind(user)
    .fetch_optional(db)
    .await
    .unwrap()
}

#[sqlx::test(migrations = false)]
async fn member_add_upserts_by_email_and_by_user_id(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);
    let created = run(
        &url,
        &[
            "user",
            "create",
            "--email",
            "bob@example.test",
            "--name",
            "Bob",
        ],
        Some("bob-password-123\n"),
    );
    assert!(created.status.success(), "{created:?}");
    let user_id = String::from_utf8(created.stdout).unwrap().trim().to_owned();
    assert!(user_id.starts_with("u-"), "{user_id:?}");
    let db = pool.connect_with(connect).await.unwrap();
    // Another administrator, so Bob may hold and leave every role.
    sqlx::raw_sql(
        "INSERT INTO public.users (user_id, name, email) VALUES ('keeper', 'K', 'k@example.test');
         INSERT INTO public.memberships (project_id, user_id, role_name)
         VALUES ('p1', 'keeper', 'administrator')",
    )
    .execute(&db)
    .await
    .unwrap();

    let first = std::iter::once(("--email", "BOB@example.test", "viewer"));
    let changes = liberty_auth::builtin_role_names()
        .iter()
        .map(|&role| ("--user", user_id.as_str(), role));
    for (selector, user, role) in first.chain(changes) {
        let args = ["add", "--project", "p1", selector, user, "--role", role];
        let result = member(&url, &args);
        assert!(result.status.success(), "{role}: {result:?}");
        let printed = String::from_utf8(result.stdout).unwrap();
        assert_eq!(printed.trim(), format!("p1\t{user_id}\t{role}"));
        assert_eq!(role_of(&db, &user_id).await.as_deref(), Some(role));
    }
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.audit_events
         WHERE command = 'member.add' AND actor_kind = 'local_operator'
           AND outcome = 'applied' AND project_id = 'p1' AND target = $1",
    )
    .bind(&user_id)
    .fetch_one(&db)
    .await
    .unwrap();
    let roles = liberty_auth::builtin_role_names().len();
    assert_eq!(usize::try_from(audited).unwrap(), roles + 1);
}

#[sqlx::test(migrations = false)]
async fn member_remove_needs_the_typed_id_and_keeps_an_administrator(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);
    let db = pool.connect_with(connect).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO public.users (user_id, name, email)
         VALUES ('ann', 'Ann', 'ann@example.test'), ('bob', 'Bob', 'bob@example.test');
         INSERT INTO public.memberships (project_id, user_id, role_name)
         VALUES ('p1', 'ann', 'administrator'), ('p1', 'bob', 'editor')",
    )
    .execute(&db)
    .await
    .unwrap();
    let remove = |user: &str, confirm: &str| {
        member(
            &url,
            &[
                "remove",
                "--project",
                "p1",
                "--user",
                user,
                "--confirm",
                confirm,
            ],
        )
    };
    assert!(!remove("bob", "ann").status.success(), "another id");
    assert_eq!(role_of(&db, "bob").await.as_deref(), Some("editor"));
    let removed = remove("bob", "bob");
    assert!(removed.status.success(), "{removed:?}");
    assert_eq!(role_of(&db, "bob").await, None);

    let last = remove("ann", "ann");
    assert!(!last.status.success());
    let stderr = String::from_utf8_lossy(&last.stderr);
    assert!(stderr.contains("last administrator"), "{stderr}");
    let demoted = member(
        &url,
        &[
            "add",
            "--project",
            "p1",
            "--user",
            "ann",
            "--role",
            "viewer",
        ],
    );
    assert!(!demoted.status.success());
    assert_eq!(role_of(&db, "ann").await.as_deref(), Some("administrator"));
}
