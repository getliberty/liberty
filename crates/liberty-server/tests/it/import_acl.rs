//! `liberty import` and the target dataset's access mode, read back
//! anonymously over HTTP: a dataset the import creates is private unless
//! `--acl-mode` names a mode, an existing dataset's mode is never changed,
//! and a resume is checked against the dataset like any run (decision
//! `2026-12-14-import-creates-private-datasets`). Human review: access
//! control.

use liberty_store::{Store, StoreOptions};
use liberty_testkit::{TestServer, spawn_server, state_with_store};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::import_cli::{export, import_into, job_of, missing_asset, prepare, text, url_of};

const DOC: &str = "{\"_id\":\"a\",\"_type\":\"t\"}\n";

/// A server over the test database with no tokens: every read is anonymous.
async fn anonymous_server(pool: PgPoolOptions, connect: &PgConnectOptions) -> TestServer {
    let store = Store::from_pool(pool.connect_lazy_with(connect.clone()), StoreOptions::TEST)
        .expect("a store over the test database");
    spawn_server(state_with_store(store)).await
}

/// How many documents of `p1.<dataset>` an anonymous query sees.
async fn anonymous_count(server: &TestServer, dataset: &str) -> serde_json::Value {
    let path = format!("/v2021-06-07/data/query/{dataset}?query=count(*)");
    let response = server.get("p1.localhost", &path).await;
    assert!(response.status.is_success(), "{}", response.status);
    response.json()["result"].clone()
}

#[sqlx::test(migrations = false)]
async fn import_creates_a_private_dataset_unless_a_mode_is_named(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url);
    let dir = export(DOC);
    let private = import_into(&url, dir.path(), "p1", "quiet", &[]);
    assert!(private.status.success(), "{private:?}");
    let stdout = text(&private.stdout);
    assert!(
        stdout.contains("created dataset p1.quiet (access mode private)"),
        "{stdout}"
    );
    assert!(
        stdout.lines().any(|line| line == "access mode: private"),
        "{stdout}"
    );
    let public = import_into(&url, dir.path(), "p1", "open", &["--acl-mode", "public"]);
    assert!(public.status.success(), "{public:?}");
    let stdout = text(&public.stdout);
    assert!(
        stdout.contains("created dataset p1.open (access mode public)"),
        "{stdout}"
    );
    assert!(
        stdout.lines().any(|line| line == "access mode: public"),
        "{stdout}"
    );
    let typo = import_into(&url, dir.path(), "p1", "typo", &["--acl-mode", "secret"]);
    assert!(!typo.status.success(), "{typo:?}");
    assert!(text(&typo.stderr).contains("unknown acl mode"), "{typo:?}");

    let server = anonymous_server(pool, &connect).await;
    assert_eq!(anonymous_count(&server, "quiet").await, 0, "private");
    assert_eq!(anonymous_count(&server, "open").await, 1, "public");
    server.shutdown().await;
}

#[sqlx::test(migrations = false)]
async fn import_never_changes_an_existing_datasets_mode(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url);
    let dir = export(DOC);
    let kept = import_into(&url, dir.path(), "p1", "seeded", &[]);
    assert!(kept.status.success(), "{kept:?}");
    let stdout = text(&kept.stdout);
    assert!(
        stdout.contains("dataset p1.seeded exists (access mode public, unchanged"),
        "`liberty seed` creates public datasets: {stdout}"
    );
    let mut db = <sqlx::PgConnection as sqlx::Connection>::connect_with(&connect)
        .await
        .unwrap();
    let jobs = || sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.import_jobs");
    let before = jobs().fetch_one(&mut db).await.unwrap();
    let refused = import_into(
        &url,
        dir.path(),
        "p1",
        "seeded",
        &["--replace", "--acl-mode", "private"],
    );
    assert!(!refused.status.success(), "{refused:?}");
    assert_eq!(jobs().fetch_one(&mut db).await.unwrap(), before);
    let stderr = text(&refused.stderr);
    assert!(
        stderr.contains("exists with access mode public, not the private"),
        "{stderr}"
    );

    let server = anonymous_server(pool, &connect).await;
    assert_eq!(anonymous_count(&server, "seeded").await, 1, "still public");
    server.shutdown().await;
}

/// The mode is the dataset's, not the job's: a resume naming another mode
/// than the dataset it created is refused like any run; one naming none
/// goes on with the mode the dataset has.
#[sqlx::test(migrations = false)]
async fn a_resume_is_checked_against_the_dataset_not_the_job(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url);
    let (dir, _) = missing_asset();
    let server = anonymous_server(pool, &connect).await;
    for (dataset, flags, mode, other, count) in [
        ("moving", &[][..], "private", "public", 0),
        ("open", &["--acl-mode", "public"], "public", "private", 1),
    ] {
        let initial = check_resume(&url, dir.path(), dataset, flags, mode, other);
        assert!(
            initial.contains(&format!(
                "created dataset p1.{dataset} (access mode {mode})"
            )),
            "{initial}"
        );
        assert_eq!(anonymous_count(&server, dataset).await, count);
    }
    server.shutdown().await;
}

/// Before the default changed, a new import left a public dataset and
/// a job without an access mode in its shaping options.
#[sqlx::test(migrations = false)]
async fn a_job_from_before_the_private_default_resumes_into_its_public_dataset(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url);
    check_resume(
        &url,
        missing_asset().0.path(),
        "seeded",
        &[],
        "public",
        "private",
    );
    let server = anonymous_server(pool, &connect).await;
    assert_eq!(anonymous_count(&server, "seeded").await, 1);
    server.shutdown().await;
}

fn check_resume(
    url: &str,
    dir: &std::path::Path,
    dataset: &str,
    flags: &[&str],
    mode: &str,
    other: &str,
) -> String {
    let failed = import_into(url, dir, "p1", dataset, flags);
    assert!(!failed.status.success(), "{failed:?}");
    let initial = text(&failed.stdout);
    assert!(
        initial.contains(&format!("(access mode {mode}")),
        "{initial}"
    );
    let job = job_of(&initial);
    let other_mode = ["--resume", job.as_str(), "--acl-mode", other];
    let refused = import_into(url, dir, "p1", dataset, &other_mode);
    assert!(!refused.status.success(), "{refused:?}");
    assert!(
        text(&refused.stderr).contains(&format!("exists with access mode {mode}")),
        "{refused:?}"
    );
    let resumed = ["--resume", job.as_str(), "--allow-failing-assets"];
    let finished = import_into(url, dir, "p1", dataset, &resumed);
    assert!(finished.status.success(), "{finished:?}");
    let stdout = text(&finished.stdout);
    assert!(
        stdout.contains(&format!(
            "dataset p1.{dataset} exists (access mode {mode}, unchanged"
        )),
        "{stdout}"
    );
    let expected = format!("access mode: {mode}");
    assert!(stdout.lines().any(|line| line == expected), "{stdout}");
    initial
}

/// A job belongs to the original dataset. Even an explicit access mode
/// must not create another dataset when the operator mistypes its name.
#[sqlx::test(migrations = false)]
async fn resume_never_creates_a_misspelled_dataset(pool: PgPoolOptions, connect: PgConnectOptions) {
    let url = url_of(&connect);
    prepare(&url);
    let (dir, _) = missing_asset();
    let failed = import_into(&url, dir.path(), "p1", "seeded", &[]);
    assert!(!failed.status.success(), "{failed:?}");
    let job = job_of(&text(&failed.stdout));
    let db = pool.connect_lazy_with(connect);
    let counts = || {
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT (SELECT count(*) FROM public.datasets), (SELECT count(*) FROM public.import_jobs)",
        )
        .fetch_one(&db)
    };
    let before = counts().await.unwrap();
    let refused = import_into(
        &url,
        dir.path(),
        "p1",
        "seded",
        &["--resume", &job, "--acl-mode", "public"],
    );
    assert!(!refused.status.success(), "{refused:?}");
    assert_eq!(counts().await.unwrap(), before);
    let stderr = text(&refused.stderr);
    assert!(stderr.contains("dataset p1.seded not found"), "{stderr}");
}
