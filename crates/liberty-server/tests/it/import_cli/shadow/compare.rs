//! End-to-end native import, authenticated raw export and offline comparison.

use std::{fs, process::Output};

use liberty_auth::DevToken;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{Capture, snapshot, source};
use crate::cli::harness::{run, url_of};
use crate::import_cli::{import_into, prepare, text};

impl Capture {
    fn compare(&self, url: &str) -> Output {
        run(
            url,
            &[
                "import-compare",
                "--source",
                self.base.to_str().unwrap(),
                "--target",
                self.expected.to_str().unwrap(),
            ],
        )
    }
}

/// Native import mints a revision. The same snapshots must still fail
/// the strict replay check, and drift below the root remains visible.
#[sqlx::test(migrations = false)]
async fn import_compare_ignores_only_the_root_revision(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let dir = tempfile::tempdir().unwrap();
    let capture = Capture::new(&dir);
    let url = url_of(&connect);
    prepare(&url);
    let document = json!({
        "_id":"private-id", "_type":"post", "_rev":"abc", "meta":{"_rev":"private-data"},
        "_createdAt":"2026-01-01T00:00:00Z", "_updatedAt":"2026-01-02T00:00:00Z"
    });
    fs::write(&capture.base, document.to_string()).unwrap();
    fs::write(
        &capture.events,
        r#"{"type":"welcome","listenerName":"all"}"#,
    )
    .unwrap();
    let imported = import_into(&url, &capture.base, "p1", "seeded", &[]);
    assert!(imported.status.success(), "{}", text(&imported.stderr));
    let token = DevToken::generate();
    let server = source(pool, &connect, &token).await;
    snapshot(
        &server,
        &format!("Bearer {}", token.expose()),
        &capture.expected,
    )
    .await;
    server.shutdown().await;
    let target = fs::read_to_string(&capture.expected).unwrap();
    assert_ne!(
        serde_json::from_str::<Value>(&target).unwrap()["_rev"],
        document["_rev"]
    );
    let matched = capture.compare(&url);
    assert!(matched.status.success(), "{}", text(&matched.stderr));
    assert!(text(&matched.stdout).contains("1 document"));
    assert!(!text(&matched.stdout).contains("private"));
    assert!(!capture.verify(&url).status.success());

    for drift in [
        target.replace("private-data", "new"),
        target.replace(
            r#""private-data""#,
            r#""private-data","_rev":"private-data""#,
        ),
        target.replace("private-data", "private-data\n"),
    ] {
        fs::write(&capture.expected, drift).unwrap();
        let changed = capture.compare(&url);
        assert!(!changed.status.success());
        assert_eq!(changed.stdout.len(), 0);
        assert!(!text(&changed.stderr).contains("private"));
    }
}
