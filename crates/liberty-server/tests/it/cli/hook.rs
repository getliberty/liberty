//! `liberty hook allow-network add|remove|list` against PostgreSQL, run
//! as the built binary: the allowlist through the local operator's
//! pipeline, a catch-all refused by `add` but listed and removable when
//! one was stored before that check. Human review: the SSRF guard.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::{prepare, run, run_checked, url_of};

#[sqlx::test(migrations = false)]
async fn allow_network_adds_lists_and_removes(pool: PgPoolOptions, connect: PgConnectOptions) {
    let url = url_of(&connect);
    prepare(&url, &[]);
    let hook = |args: &[&str]| {
        let args = [&["hook", "allow-network"], args].concat();
        let output = run_checked(&url, &args, None);
        String::from_utf8(output.stdout).expect("utf-8")
    };
    assert_eq!(hook(&["add", "10.1.2.3/16"]), "10.1.0.0/16\tadded\n");
    assert_eq!(hook(&["add", "10.1.0.0/16"]), "10.1.0.0/16\tunchanged\n");

    let wide = run(&url, &["hook", "allow-network", "add", "0.0.0.0/0"]);
    assert!(!wide.status.success(), "{wide:?}");
    let stderr = String::from_utf8_lossy(&wide.stderr);
    assert!(stderr.contains("every address"), "{stderr}");

    let db = pool.connect_with(connect).await.unwrap();
    sqlx::query(
        "INSERT INTO webhook_network_allowlist (cidr, added_by) VALUES ('0.0.0.0/0', 'old')",
    )
    .execute(&db)
    .await
    .unwrap();
    assert_eq!(hook(&["list"]), "0.0.0.0/0\n10.1.0.0/16\n");
    assert_eq!(hook(&["remove", "0.0.0.0/0"]), "0.0.0.0/0\tremoved\n");
    assert_eq!(hook(&["remove", "0.0.0.0/0"]), "0.0.0.0/0\tunchanged\n");
    assert_eq!(hook(&["list"]), "10.1.0.0/16\n");
}
