//! `liberty project create` against PostgreSQL, run as the built binary:
//! stdout is exactly the generated id, the project belongs to the named
//! organization, the operator joins nothing, and a missing organization
//! fails without a project.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::cli::harness::{prepare, run, run_checked, url_of};

#[sqlx::test(migrations = false)]
async fn project_create_prints_the_new_id(pool: PgPoolOptions, connect: PgConnectOptions) {
    let url = url_of(&connect);
    prepare(&url, &[]);
    let args = [
        "project",
        "create",
        "--organization",
        "default",
        "--name",
        "Docs",
    ];
    let output = run_checked(&url, &args, None);
    let stdout = std::str::from_utf8(&output.stdout).expect("utf-8");
    let id = stdout.strip_suffix('\n').expect("one line");
    assert!(
        id.len() == 8
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
        "{stdout:?}"
    );
    let db = pool.connect_with(connect).await.unwrap();
    let (organization, name, members): (String, String, i64) = sqlx::query_as(
        "SELECT p.organization_id, p.display_name,
                (SELECT count(*) FROM memberships m WHERE m.project_id = p.project_id)
         FROM projects p WHERE p.project_id = $1",
    )
    .bind(id)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(
        (organization.as_str(), name.as_str(), members),
        ("default", "Docs", 0)
    );

    let missing = run(
        &url,
        &[
            "project",
            "create",
            "--organization",
            "nowhere",
            "--name",
            "X",
        ],
    );
    assert!(!missing.status.success(), "{missing:?}");
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.contains("organization nowhere"), "{stderr}");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM projects")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

#[sqlx::test(migrations = false)]
async fn org_and_project_cli_lifecycle_round_trip(pool: PgPoolOptions, connect: PgConnectOptions) {
    let url = url_of(&connect);
    prepare(&url, &[]);
    let db = pool.connect_with(connect).await.unwrap();

    // 1. liberty org create
    let out = run_checked(
        &url,
        &["org", "create", "--name", "Agency", "--slug", "agency"],
        None,
    );
    let org_id = std::str::from_utf8(&out.stdout)
        .unwrap()
        .strip_suffix('\n')
        .unwrap()
        .to_owned();
    assert!(org_id.starts_with('o') && org_id.len() == 9, "{org_id}");

    // 2. liberty org update (rename + clear slug)
    let out = run_checked(
        &url,
        &[
            "org",
            "update",
            "--organization",
            &org_id,
            "--name",
            "Agency Labs",
            "--clear-slug",
        ],
        None,
    );
    assert_eq!(
        std::str::from_utf8(&out.stdout).unwrap(),
        format!("{org_id}\tAgency Labs\t-\n")
    );

    // 3. liberty project create + update inside that org
    let out = run_checked(
        &url,
        &[
            "project",
            "create",
            "--organization",
            &org_id,
            "--name",
            "Site",
        ],
        None,
    );
    let proj_id = std::str::from_utf8(&out.stdout)
        .unwrap()
        .strip_suffix('\n')
        .unwrap()
        .to_owned();

    let out = run_checked(
        &url,
        &[
            "project",
            "update",
            "--project",
            &proj_id,
            "--name",
            "Site v2",
        ],
        None,
    );
    assert_eq!(
        std::str::from_utf8(&out.stdout).unwrap(),
        format!("{proj_id}\tSite v2\n")
    );

    // 4. Org delete refused while project exists, and default org always refused.
    assert!(
        !run(
            &url,
            &[
                "org",
                "delete",
                "--organization",
                &org_id,
                "--confirm",
                &org_id
            ]
        )
        .status
        .success()
    );
    assert!(
        !run(
            &url,
            &[
                "org",
                "delete",
                "--organization",
                "default",
                "--confirm",
                "default"
            ]
        )
        .status
        .success()
    );

    // 5. Wrong confirmation refused; exact confirmation deletes project then org.
    assert!(
        !run(
            &url,
            &[
                "project",
                "delete",
                "--project",
                &proj_id,
                "--confirm",
                "wrongid1"
            ]
        )
        .status
        .success()
    );
    run_checked(
        &url,
        &[
            "project",
            "delete",
            "--project",
            &proj_id,
            "--confirm",
            &proj_id,
        ],
        None,
    );
    run_checked(
        &url,
        &[
            "org",
            "delete",
            "--organization",
            &org_id,
            "--confirm",
            &org_id,
        ],
        None,
    );

    let commands: Vec<String> = sqlx::query_scalar(
        "SELECT command FROM audit_events WHERE outcome = 'applied' ORDER BY event_id",
    )
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(
        commands,
        [
            "org.create",
            "org.update",
            "project.create",
            "project.update",
            "project.delete",
            "org.delete",
        ]
    );
}
