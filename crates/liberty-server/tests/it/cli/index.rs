//! Integration tests for `liberty index` against PostgreSQL.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::{prepare, run, url_of};

/// Runs `liberty index <args>`, which must succeed; its standard output.
fn index(url: &str, args: &[&str]) -> String {
    let output = run(url, &[&["index"], args].concat());
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[sqlx::test(migrations = false)]
async fn indexes_are_created_listed_and_dropped(_pool: PgPoolOptions, connect: PgConnectOptions) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);

    assert_eq!(index(&url, &["list"]), "");
    let created = index(&url, &["create", "slug.current"]);
    assert_eq!(created, "created slug.current asc\n");
    let again = index(&url, &["create", "slug.current asc"]);
    assert_eq!(again, "slug.current asc exists already\n");
    index(&url, &["create", "references()"]);
    assert_eq!(index(&url, &["list"]), "references()\nslug.current asc\n");
    let dropped = index(&url, &["drop", "slug.current"]);
    assert_eq!(dropped, "dropped slug.current asc\n");
    let again = index(&url, &["drop", "slug.current"]);
    assert_eq!(again, "slug.current asc does not exist\n");
    assert_eq!(index(&url, &["list"]), "references()\n");
}

/// Refused as a usage error, before anything connects.
#[test]
fn what_no_index_serves_is_a_usage_error() {
    for (text, why) in [
        ("tags[0]", "is not an index"),
        ("_updatedAt desc", "is always indexed"),
    ] {
        let output = run("postgres://u@127.0.0.1:1/db", &["index", "create", text]);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(why), "{stderr}");
    }
}
