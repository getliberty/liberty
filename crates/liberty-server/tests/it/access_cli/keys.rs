//! `liberty key` against PostgreSQL, as the built binary: the key setup,
//! rotation and retirement `deploy/README.md` ("Webhook secret keys")
//! documents. That values move and a key in use is never retired is
//! `liberty-manage`'s `keys` tests.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::cli::harness::{run, run_checked, url_of};

fn stdout(output: &std::process::Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("utf-8")
}

/// The first field of each line.
fn ids(output: &std::process::Output) -> Vec<String> {
    stdout(output)
        .lines()
        .map(|line| line.split('\t').next().unwrap().to_owned())
        .collect()
}

#[sqlx::test(migrations = false)]
async fn key_init_rotate_list_rewrap_and_retire(_pool: PgPoolOptions, connect: PgConnectOptions) {
    let url = url_of(&connect);
    run_checked(&url, &["migrate"], None);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("keys");
    let file = file.to_str().unwrap();

    let init = run_checked(&url, &["key", "init", "--key-file", file], None);
    let [first] = ids(&init).try_into().unwrap();
    assert_eq!(stdout(&init), format!("{first}\t-\tchanged\n"));
    let again = run_checked(&url, &["key", "init", "--key-file", file], None);
    assert_eq!(stdout(&again), format!("{first}\t-\tunchanged\n"));

    let rotate = run_checked(&url, &["key", "rotate", "--key-file", file], None);
    let [second] = ids(&rotate).try_into().unwrap();
    assert_eq!(stdout(&rotate), format!("{second}\t{first}\tchanged\n"));
    let list = run_checked(&url, &["key", "list"], None);
    let states: Vec<_> = stdout(&list)
        .lines()
        .map(|line| line.split('\t').take(3).collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(
        states,
        [format!("{first} retiring 0"), format!("{second} active 0")]
    );

    let rewrap = run_checked(&url, &["key", "rewrap", "--key-file", file], None);
    assert_eq!(stdout(&rewrap), "rewrapped\t0\tskipped\t0\n");
    let active = run(&url, &["key", "retire", "--confirm", &second]);
    assert!(!active.status.success(), "{active:?}");
    let retire = run_checked(&url, &["key", "retire", "--confirm", &first], None);
    assert_eq!(stdout(&retire), format!("{first}\tretired\n"));

    // Another key file cannot take over: `rotate` is the way to add a key.
    let other = dir.path().join("other");
    let refused = run(
        &url,
        &["key", "init", "--key-file", other.to_str().unwrap()],
    );
    assert!(!refused.status.success(), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("liberty key rotate"), "{stderr}");
}
