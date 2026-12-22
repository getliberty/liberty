//! The Console app the listener serves next to its API.

use std::net::SocketAddr;

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{HOST, Response, command, start_with};
use crate::cli::harness::{prepare, url_of};

fn get(addr: SocketAddr, path: &str) -> Response {
    ureq::get(&format!("http://{addr}{path}"))
        .header("Host", HOST)
        .config()
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .call()
        .unwrap()
}

#[sqlx::test(migrations = false)]
async fn serves_the_app_beside_its_api(_: PgPoolOptions, connect: PgConnectOptions) {
    let db = url_of(&connect);
    prepare(&db, &["p1"]);
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    std::fs::create_dir_all(app.join("assets")).unwrap();
    std::fs::write(app.join("index.html"), "<title>Console</title>").unwrap();
    std::fs::write(app.join("assets/index-1a2b.js"), "export {}").unwrap();
    std::fs::write(dir.path().join("private"), "secret").unwrap();
    let mut command = command(&db);
    command.env("LIBERTY_CONSOLE_APP", &app);
    let (_guard, addr) = start_with(command).await;

    let root = get(addr, "/");
    assert_eq!(root.status(), 308);
    assert_eq!(root.headers()["location"], "/console/");

    // A reloaded page of the app is the app; its HTML names the current assets.
    for path in ["/console/", "/console/projects/p1"] {
        let mut page = get(addr, path);
        assert_eq!(page.status(), 200, "{path}");
        assert_eq!(page.headers()["cache-control"], "no-store");
        assert_eq!(page.headers()["x-content-type-options"], "nosniff");
        let policy = page.headers()["content-security-policy"].to_str().unwrap();
        assert!(policy.contains("frame-ancestors 'none'"), "{policy}");
        let html = page.body_mut().read_to_string().unwrap();
        assert_eq!(html, "<title>Console</title>");
    }
    let asset = get(addr, "/console/assets/index-1a2b.js");
    assert_eq!(asset.status(), 200);
    assert_eq!(
        asset.headers()["cache-control"],
        "public, max-age=31536000, immutable"
    );

    // Missing files and API paths never answer with the app.
    for path in [
        "/console/assets/index-0000.js",
        "/console/assets/..%2f..%2fprivate",
        "/console/api/v1/unknown",
    ] {
        let missing = get(addr, path);
        assert_eq!(missing.status(), 404, "{path}");
        assert_ne!(
            missing
                .headers()
                .get("cache-control")
                .map(http::HeaderValue::as_bytes),
            Some(&b"public, max-age=31536000, immutable"[..])
        );
    }
    // Outside the app, the API's browser guard still answers.
    for path in ["/console/api/v1/auth/session", "/private"] {
        assert_eq!(get(addr, path).status(), 403, "{path}");
    }
}

#[tokio::test]
async fn refuses_an_incomplete_app_and_an_open_listener_without_a_proxy() {
    let empty = tempfile::tempdir().unwrap();
    for (http, app, expected) in [
        ("127.0.0.1:0", empty.path().to_str(), "index.html"),
        ("0.0.0.0:0", None, "--trusted-proxies"),
    ] {
        let mut command = command("postgres://u@127.0.0.1:1/db");
        command.args(["--http", http, "--host", HOST]);
        if let Some(app) = app {
            command.args(["--app", app]);
        }
        let out = command.output().await.unwrap();
        assert!(!out.status.success());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(expected), "{err}");
    }
}
