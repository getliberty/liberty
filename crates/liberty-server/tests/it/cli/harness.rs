//! One-shot Liberty commands. Clear the parent environment before adding
//! test-specific settings. Never include arguments, stdin or child output
//! in a setup failure: they can carry database credentials or new tokens.

use std::io::Write as _;
use std::process::{Command, Output, Stdio};

use sqlx::ConnectOptions as _;
use sqlx::postgres::PgConnectOptions;

pub(crate) fn command(args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_liberty"));
    cmd.env_clear().args(args);
    cmd
}

pub(crate) fn invoke(args: &[&str]) -> Output {
    command(args).output().expect("liberty runs")
}

/// Runs `liberty` with `args` against `url`, with no `LIBERTY_*`
/// variables; the caller checks the outcome.
pub(crate) fn run(url: &str, args: &[&str]) -> Output {
    run_with_input(url, args, None)
}

/// As `run` with optional stdin for account and role commands.
pub(crate) fn run_with_input(url: &str, args: &[&str], stdin: Option<&str>) -> Output {
    let mut cmd = command(args);
    cmd.args(["--database-url", url])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut child = cmd.spawn().expect("liberty spawns");
    if let Some(input) = stdin {
        child
            .stdin
            .as_mut()
            .expect("stdin piped")
            .write_all(input.as_bytes())
            .expect("write stdin");
    }
    child.wait_with_output().expect("wait for liberty")
}

/// Checked variant for setup. The status identifies how the child exited.
#[track_caller]
pub(crate) fn run_checked(url: &str, args: &[&str], stdin: Option<&str>) -> Output {
    let output = run_with_input(url, args, stdin);
    assert!(
        output.status.success(),
        "liberty setup failed: {}",
        output.status
    );
    output
}

/// Use the test database and connection settings assigned by `sqlx`. Do not
/// reconstruct the URL from a possibly different parent database.
pub(crate) fn url_of(connect: &PgConnectOptions) -> String {
    connect.get_database().expect("a test database");
    connect.to_url_lossy().into()
}

/// Migrates the database at `url` and creates `projects` (each with a
/// dataset `d1`).
pub(crate) fn prepare(url: &str, projects: &[&str]) {
    run_checked(url, &["migrate"], None);
    for project in projects {
        seed(url, project, "d1");
    }
}

pub(crate) fn seed(url: &str, project: &str, dataset: &str) {
    run_checked(
        url,
        &["seed", "--project", project, "--dataset", dataset],
        None,
    );
}

#[test]
fn cli_url_follows_the_assigned_database_and_connection_options() {
    let source = PgConnectOptions::new_without_pgpass()
        .host("127.0.0.1")
        .port(15432)
        .username("test_user")
        .database("isolated_db")
        .ssl_mode(sqlx::postgres::PgSslMode::Disable);
    let parsed = url_of(&source).parse::<PgConnectOptions>().unwrap();
    assert_eq!(parsed.get_database(), source.get_database());
    assert_eq!(parsed.get_port(), source.get_port());
    assert_eq!(parsed.get_username(), source.get_username());
    assert!(matches!(
        parsed.get_ssl_mode(),
        sqlx::postgres::PgSslMode::Disable
    ));
}
