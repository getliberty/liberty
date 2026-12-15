//! Exercise the offline replay command on a fresh PostgreSQL database.
//! Only the test fixture opens a listener. The CLI runs after it shuts down.

mod compare;

use std::{fs, path::PathBuf, process::Output, sync::Arc, time::Duration};

use liberty_auth::{DevToken, DevTokenAuthenticator, User};
use liberty_store::{Store, StoreOptions};
use liberty_testkit::{TestServer, TestStream, builder_with_store, spawn_server};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{prepare, run, text, url_of};

const HOST: &str = "p1.localhost";
const LISTEN: &str = "/v2025-02-19/data/listen/seeded?query=*&includeResult=true&includePreviousRevision=true&includeAllVersions=true";
const EXPORT: &str = "/v2025-02-19/data/export/seeded";

struct Capture {
    base: PathBuf,
    events: PathBuf,
    expected: PathBuf,
}

impl Capture {
    fn new(dir: &tempfile::TempDir) -> Self {
        Self {
            base: dir.path().join("base.ndjson"),
            events: dir.path().join("events.ndjson"),
            expected: dir.path().join("expected.ndjson"),
        }
    }

    fn verify(&self, url: &str) -> Output {
        run(
            url,
            &[
                "shadow",
                "verify",
                "--snapshot",
                self.base.to_str().unwrap(),
                "--events",
                self.events.to_str().unwrap(),
                "--compare",
                self.expected.to_str().unwrap(),
            ],
        )
    }
}

#[sqlx::test(migrations = false)]
async fn replay_is_local_and_reports_drift(_pool: PgPoolOptions, connect: PgConnectOptions) {
    let dir = tempfile::tempdir().unwrap();
    let capture = Capture::new(&dir);
    let doc = r#"{"_id":"a","_type":"post","_rev":"abc","title":"private title"}"#;
    fs::write(&capture.base, doc).unwrap();
    fs::write(
        &capture.events,
        r#"{"type":"welcome","listenerName":"all"}"#,
    )
    .unwrap();
    fs::write(&capture.expected, doc).unwrap();
    let url = url_of(&connect);
    let matched = capture.verify(&url);
    assert!(matched.status.success(), "{}", text(&matched.stderr));
    assert!(text(&matched.stdout).contains("Document replay matched"));
    fs::write(&capture.expected, doc.replace("private title", "incorrect")).unwrap();
    let mismatch = capture.verify(&url);
    assert!(!mismatch.status.success());
    assert_eq!(mismatch.stdout.len(), 0);
    assert!(!text(&mismatch.stderr).contains("private title"));
}

async fn source(pool: PgPoolOptions, connect: &PgConnectOptions, token: &DevToken) -> TestServer {
    let store =
        Store::from_pool(pool.connect_lazy_with(connect.clone()), StoreOptions::TEST).unwrap();
    let user = User::dev("shadow", "Test", "shadow@example.test", "test");
    let auth = DevTokenAuthenticator::new(token, user, ["p1".parse().unwrap()].into());
    let state = builder_with_store(store)
        .auth(Arc::new(auth))
        .build()
        .unwrap();
    spawn_server(state).await
}

async fn snapshot(server: &TestServer, auth: &str, path: &std::path::Path) {
    let response = server
        .request("GET", HOST, EXPORT, &[("authorization", auth)])
        .await;
    assert_eq!(response.status, 200);
    fs::write(path, response.body).unwrap();
}

async fn commit(server: &TestServer, auth: &str, mutations: Value) {
    let response = server
        .send(
            "POST",
            HOST,
            "/v2025-02-19/data/mutate/seeded?visibility=sync",
            &[
                ("authorization", auth),
                ("content-type", "application/json"),
            ],
            json!({"mutations": mutations}).to_string(),
        )
        .await;
    assert_eq!(response.status, 200);
}

// The production framer emits one JSON data line per event. Restore the
// wire enum's tag from the event name, preserving the rest of the payload.
async fn next(stream: &mut TestStream) -> Value {
    let wait = Duration::from_secs(5);
    tokio::time::timeout(wait, async {
        loop {
            let frame = stream.next_event(wait).await.expect("listener closed");
            if frame.starts_with(':') {
                continue;
            }
            let field = |key: &str| {
                frame
                    .lines()
                    .find_map(|line| line.strip_prefix(key))
                    .unwrap()
            };
            let mut data: Value = serde_json::from_str(field("data: ")).unwrap();
            assert!(
                data.as_object_mut()
                    .unwrap()
                    .insert("type".into(), json!(field("event: ")))
                    .is_none()
            );
            return data;
        }
    })
    .await
    .expect("listener event before deadline")
}

async fn listener(server: &TestServer, auth: &str) -> (TestStream, Value) {
    let mut stream = server
        .open_stream(HOST, LISTEN, &[("authorization", auth)])
        .await;
    assert_eq!(stream.status, 200);
    let welcome = next(&mut stream).await;
    assert_eq!(welcome["type"], "welcome");
    (stream, welcome)
}

// A sync write is queryable before the sequencer publishes it. Wait for
// the whole seed transaction on a separate subscription so it cannot
// straddle the opening export of the actual rehearsal.
async fn seed(server: &TestServer, auth: &str) {
    let (mut stream, _) = listener(server, auth).await;
    commit(
        server,
        auth,
        json!([
            {"create":{"_id":"a","_type":"post","title":"before"}},
            {"create":{"_id":"remove","_type":"post"}}
        ]),
    )
    .await;
    for ordinal in 1..=2 {
        let event = next(&mut stream).await;
        assert_eq!(event["transactionTotalEvents"], 2);
        assert_eq!(event["transactionCurrentEvent"], ordinal);
    }
}

#[sqlx::test(migrations = false)]
async fn replay_production_listener_against_independent_exports(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url);
    let token = DevToken::generate();
    let server = source(pool, &connect, &token).await;
    let bearer = format!("Bearer {}", token.expose());
    seed(&server, &bearer).await;
    let (mut stream, welcome) = listener(&server, &bearer).await;

    let dir = tempfile::tempdir().unwrap();
    let capture = Capture::new(&dir);
    snapshot(&server, &bearer, &capture.base).await;
    commit(
        &server,
        &bearer,
        json!([
            {"patch":{"id":"a","set":{"title":"after"}}},
            {"create":{"_id":"drafts.b","_type":"post","title":"private draft"}}
        ]),
    )
    .await;
    commit(&server, &bearer, json!([{"delete":{"id":"remove"}}])).await;
    let mut rows = vec![welcome];
    for _ in 0..3 {
        rows.push(next(&mut stream).await);
    }
    snapshot(&server, &bearer, &capture.expected).await;
    drop(stream);
    server.shutdown().await;
    check_capture(&capture, &url, rows);
}

fn check_capture(capture: &Capture, url: &str, rows: Vec<Value>) {
    let write = |rows: &[Value]| {
        fs::write(
            &capture.events,
            rows.iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
    };
    write(&rows);
    let matched = capture.verify(url);
    assert!(matched.status.success(), "{}", text(&matched.stderr));
    assert!(text(&matched.stdout).contains("2 documents, 2 transactions, 3 events"));

    write(&rows[..2]);
    let truncated = capture.verify(url);
    assert!(!truncated.status.success());
    assert!(text(&truncated.stderr).contains("incomplete final transaction"));

    let mut raw = rows;
    for row in &mut raw {
        assert!(row.as_object_mut().unwrap().remove("type").is_some());
    }
    write(&raw);
    let untagged = capture.verify(url);
    assert!(!untagged.status.success());
    assert!(text(&untagged.stderr).contains("SSE event"));
    assert!(!text(&untagged.stderr).contains(raw[0]["listenerName"].as_str().unwrap()));
}
