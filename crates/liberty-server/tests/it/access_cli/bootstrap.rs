//! The deploy quick start (`deploy/README.md`), run as the built binary on an
//! empty database: `liberty migrate`, `liberty user create`,
//! `liberty admin bootstrap`, then the organization roles it left
//! (`liberty org`), the first project (`liberty project create`,
//! `liberty member add`) and audit retention (`liberty audit prune`).
//! That an organization administrator may instead create projects over HTTP
//! (`sanity projects create`) is `liberty-api`'s
//! `only_organization_administrators_create_projects`.

use std::process::Output;

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::cli::harness::{command, run, run_checked, run_with_input, url_of};

fn stdout(output: &Output) -> &str {
    std::str::from_utf8(&output.stdout).expect("utf-8")
}

fn create_user(url: &str, id: &str) {
    let args = [
        "user",
        "create",
        "--email",
        &format!("{id}@example.test"),
        "--name",
        id,
        "--id",
        id,
    ];
    run_checked(url, &args, Some("a-long-enough-passphrase\n"));
}

/// `liberty migrate` with the first administrator in its environment.
fn migrate_with_admin(url: &str, email: &str, password: Option<&str>) -> Output {
    let mut command = command(&["migrate", "--database-url", url]);
    command.env("LIBERTY_ADMIN_EMAIL", email);
    if let Some(password) = password {
        command.env("LIBERTY_ADMIN_PASSWORD", password);
    }
    command.output().expect("liberty runs")
}

#[sqlx::test(migrations = false)]
async fn migrate_creates_the_first_administrator_once(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    let list = ["org", "list", "--organization", "default"];
    let members = || run_checked(&url, &list, None);

    // Unset in a dashboard often means empty.
    assert!(migrate_with_admin(&url, "", Some("")).status.success());
    assert_eq!(stdout(&members()), "");
    let refused = migrate_with_admin(&url, "ann@example.test", Some(""));
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("LIBERTY_ADMIN_PASSWORD"), "{stderr}");

    let first = migrate_with_admin(&url, "ann@example.test", Some("a-long-passphrase"));
    assert!(first.status.success(), "{first:?}");
    assert!(!stdout(&first).contains("a-long-passphrase"));
    let created = stdout(&members()).to_owned();
    assert!(created.ends_with("\tadministrator\n"), "{created}");

    let pool = pool.connect_lazy_with(connect);
    let accounts = "SELECT email, password_hash FROM public.users";
    let before: Vec<(String, String)> = sqlx::query_as(accounts).fetch_all(&pool).await.unwrap();
    assert_eq!(before.len(), 1);

    // A later deploy changes neither the account nor who administers.
    for email in ["ann@example.test", "eve@example.test"] {
        let again = migrate_with_admin(&url, email, Some("another-passphrase"));
        assert!(again.status.success(), "{again:?}");
    }
    let after: Vec<(String, String)> = sqlx::query_as(accounts).fetch_all(&pool).await.unwrap();
    assert_eq!(after, before);
    assert_eq!(stdout(&members()), created);
}

#[sqlx::test(migrations = false)]
async fn quick_start_bootstraps_a_fresh_install_without_sql(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    run_checked(&url, &["migrate"], None);
    create_user(&url, "ann");
    let bootstrap = ["admin", "bootstrap", "--user", "ann"];
    let first = run_checked(&url, &bootstrap, None);
    assert_eq!(stdout(&first), "ann\tdefault\tchanged\n");
    let again = run_checked(&url, &bootstrap, None);
    assert_eq!(stdout(&again), "ann\tdefault\tunchanged\n", "idempotent");

    create_user(&url, "bob");
    let refused = run(&url, &["admin", "bootstrap", "--user", "bob"]);
    assert!(!refused.status.success(), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("liberty user grant-admin"), "{stderr}");

    // Further administrators come from the organization commands.
    let add = [
        "org",
        "add",
        "--organization",
        "default",
        "--user",
        "bob",
        "--role",
        "member",
    ];
    run_checked(&url, &add, None);
    let list = run_checked(&url, &["org", "list", "--organization", "default"], None);
    assert_eq!(stdout(&list), "ann\tadministrator\nbob\tmember\n");
    let last = run(
        &url,
        &[
            "org",
            "remove",
            "--organization",
            "default",
            "--user",
            "ann",
            "--confirm",
            "ann",
        ],
    );
    assert!(!last.status.success(), "the last administrator stays");

    // A first project, administered by the bootstrapped person.
    let args = [
        "project",
        "create",
        "--organization",
        "default",
        "--name",
        "Docs",
    ];
    let created = run_checked(&url, &args, None);
    let project = stdout(&created).trim_end().to_owned();
    let member = [
        "member",
        "add",
        "--project",
        &project,
        "--user",
        "ann",
        "--role",
        "administrator",
    ];
    run_checked(&url, &member, None);

    let db = pool.connect_with(connect).await.unwrap();
    let audited: Vec<String> = sqlx::query_scalar(
        "SELECT command FROM audit_events WHERE outcome = 'applied' ORDER BY event_id",
    )
    .fetch_all(&db)
    .await
    .unwrap();
    assert!(
        audited.starts_with(&["admin.bootstrap".to_owned(), "admin.bootstrap".to_owned()])
            && audited.contains(&"org_member.add".to_owned())
            && audited.ends_with(&["project.create".to_owned(), "member.add".to_owned()]),
        "{audited:?}"
    );
}

#[sqlx::test(migrations = false)]
async fn audit_prune_plans_and_prunes_through_the_binary(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    run_checked(&url, &["migrate"], None);
    let db = pool.connect_with(connect).await.unwrap();
    sqlx::query(
        "INSERT INTO audit_events (at, actor_kind, actor_id, front_end, command, target, outcome)
         SELECT now() - interval '400 days', 'robot', 'r1', 'cli', 'cors.add', 'project:p1',
                'applied'
         FROM generate_series(1, 3)",
    )
    .execute(&db)
    .await
    .unwrap();
    let plan = run_checked(
        &url,
        &["audit", "prune", "--retention-days", "365", "--dry-run"],
        None,
    );
    let plan: serde_json::Value = serde_json::from_str(stdout(&plan)).unwrap();
    assert_eq!(plan["change"]["before"]["auditEvents"], 3, "{plan}");

    let below = run(
        &url,
        &[
            "audit",
            "prune",
            "--retention-days",
            "30",
            "--confirm",
            "instance",
        ],
    );
    assert!(!below.status.success(), "below the floor");
    let unconfirmed = run_with_input(&url, &["audit", "prune", "--retention-days", "365"], None);
    assert!(
        !unconfirmed.status.success(),
        "needs --confirm or --dry-run"
    );

    let pruned = run_checked(
        &url,
        &[
            "audit",
            "prune",
            "--retention-days",
            "365",
            "--confirm",
            "instance",
        ],
        None,
    );
    let line = stdout(&pruned);
    assert!(line.ends_with("\t3\n"), "{line:?}");
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE command = 'cors.add'")
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(left, 0);
}
