//! Issuer key rotation on a running listener: SIGHUP re-reads the JWKS
//! file. Each step waits for the process to report the reload.

use std::{net::SocketAddr, time::Duration};

use jsonwebtoken::get_current_timestamp;
use liberty_auth::TestIssuer;
use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tempfile::NamedTempFile;
use tokio::io::{AsyncBufReadExt as _, BufReader, Lines};
use tokio::process::ChildStderr;
use ureq::http::StatusCode;

use super::{
    HOST, ISSUER, SCOPE, SUBJECT, issuer_flags, link_reader, list, prepare, start, url_of,
};
use crate::background::harness::ChildGuard;

fn publish(file: &NamedTempFile, keys: &[&TestIssuer]) {
    let keys: Vec<Value> = keys
        .iter()
        .map(|issuer| serde_json::from_slice::<Value>(&issuer.jwks()).unwrap()["keys"][0].clone())
        .collect();
    std::fs::write(file.path(), json!({ "keys": keys }).to_string()).unwrap();
}

/// A fresh token, so no earlier refusal of the same digest is cached.
fn status(addr: SocketAddr, issuer: &TestIssuer) -> StatusCode {
    let now = get_current_timestamp();
    let claims = json!({"iss":ISSUER,"aud":format!("https://{HOST}/mcp"),"sub":SUBJECT,
        "client_id":"test-reader","jti":uuid::Uuid::new_v4().to_string(),"iat":now,
        "exp":now+300,"scope":SCOPE});
    list(addr, Some(&issuer.sign("at+jwt", &claims).unwrap())).status()
}

/// Send SIGHUP and return the process's report of that reload.
async fn hangup(listener: &ChildGuard, log: &mut Lines<BufReader<ChildStderr>>) -> String {
    let id = listener.0.as_ref().unwrap().id().unwrap();
    let pid = Pid::from_raw(i32::try_from(id).unwrap()).unwrap();
    kill_process(pid, Signal::HUP).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(line) = log.next_line().await.unwrap() {
            if line.contains("OAuth JWKS reload") {
                return line;
            }
        }
        panic!("MCP process exited before reloading");
    })
    .await
    .unwrap()
}

#[sqlx::test(migrations = false)]
async fn sighup_rotates_issuer_keys_without_a_restart(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = url_of(&connect);
    prepare(&db, &["p1"]);
    link_reader(&db, pool, connect).await;
    let (old, new) = (
        TestIssuer::new("old").unwrap(),
        TestIssuer::new("new").unwrap(),
    );
    let keys = NamedTempFile::new().unwrap();
    publish(&keys, &[&old]);
    let mut flags = vec!["--projects"];
    flags.extend(issuer_flags(&keys));
    let (mut listener, addr) = start(&db, &flags).await;
    let stderr = listener.0.as_mut().unwrap().stderr.take().unwrap();
    let mut log = BufReader::new(stderr).lines();
    assert_eq!(status(addr, &old), StatusCode::OK);
    assert_eq!(status(addr, &new), StatusCode::UNAUTHORIZED);

    // Overlap: publish the next key next to the current one.
    publish(&keys, &[&old, &new]);
    assert!(hangup(&listener, &mut log).await.contains("reloaded"));
    assert_eq!(status(addr, &old), StatusCode::OK);
    assert_eq!(status(addr, &new), StatusCode::OK);

    // Retire the old key: its tokens stop at once.
    publish(&keys, &[&new]);
    assert!(hangup(&listener, &mut log).await.contains("reloaded"));
    assert_eq!(status(addr, &old), StatusCode::UNAUTHORIZED);
    assert_eq!(status(addr, &new), StatusCode::OK);

    // A broken file is reported, redacted, and changes nothing.
    std::fs::write(
        keys.path(),
        r#"{"keys":[{"kty":"oct","k":"secret-canary"}]}"#,
    )
    .unwrap();
    let report = hangup(&listener, &mut log).await;
    assert!(report.contains("reload failed"), "{report}");
    assert!(!report.contains("secret-canary"), "{report}");
    assert_eq!(status(addr, &old), StatusCode::UNAUTHORIZED);
    assert_eq!(status(addr, &new), StatusCode::OK);
    listener.terminate().await;
}
