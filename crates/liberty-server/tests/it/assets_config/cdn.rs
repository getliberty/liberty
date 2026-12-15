//! Asset uploads and downloads through the real binary and its configured hosts.

use std::net::SocketAddr;

use liberty_store::AssetAccess;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{DEV_TOKEN, PNG_1X1, RunningServer};
use crate::cli::harness::{prepare, run, url_of};
use crate::import_cli::{export, import_into, text};

fn assert_upload_and_cdn_fetch(addr: SocketAddr, access: AssetAccess) {
    let upload_url = format!("http://{addr}/v2021-06-07/assets/images/d1");
    let project_host = format!("p1.localhost:{}", addr.port());
    let auth = format!("Bearer {DEV_TOKEN}");
    let mut resp = ureq::post(&upload_url)
        .header("Host", &project_host)
        .header("Authorization", &auth)
        .header("Content-Type", "image/png")
        .send(PNG_1X1)
        .expect("POST /assets/images/d1");
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.body_mut().read_json().expect("upload JSON");
    let doc_url = body["document"]["url"].as_str().expect("document.url");
    let doc_path = body["document"]["path"].as_str().expect("document.path");
    assert_eq!(doc_url, format!("https://cdn.example.test/{doc_path}"));

    let asset_url = format!("http://{addr}/{doc_path}");
    for host in ["cdn.example.test", "extra-cdn.example.test", &project_host] {
        let mut get = ureq::get(&asset_url).header("Host", host);
        if access == AssetAccess::Private {
            let denied = get.call().expect_err("no token for private image");
            assert!(
                matches!(denied, ureq::Error::StatusCode(401)),
                "{host}: {denied}"
            );
            get = ureq::get(&asset_url)
                .header("Host", host)
                .header("Authorization", &auth);
        }
        let mut fetched = get
            .call()
            .unwrap_or_else(|err| panic!("GET /{doc_path} on {host}: {err}"));
        assert_eq!(fetched.status(), 200, "host {host}");
        let cache = fetched.headers()["cache-control"].to_str().unwrap();
        assert!(cache.contains(access.as_str()), "{host}: {cache}");
        match access {
            AssetAccess::Private => assert!(cache.contains("no-cache"), "{cache}"),
            AssetAccess::Public => assert!(cache.contains("immutable"), "{cache}"),
        }
        assert_eq!(fetched.body_mut().read_to_vec().expect("bytes"), PNG_1X1);
    }

    // Non-CDN routes on a CDN-only host answer 404.
    let non_cdn = ureq::get(&format!("http://{addr}/v2021-06-07/data/query/d1?query=*"))
        .header("Host", "cdn.example.test")
        .config()
        .http_status_as_error(false)
        .build()
        .call()
        .expect("GET query on CDN host");
    assert_eq!(non_cdn.status(), 404);
}

#[sqlx::test(migrations = false)]
async fn cdn_host_routing_serves_uploaded_assets_end_to_end(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);
    check_hosts(&url, AssetAccess::Public).await;
}

async fn check_hosts(url: &str, access: AssetAccess) {
    let server = RunningServer::start(
        url,
        &[
            "--blob-url=memory://",
            "--public-cdn-url=https://cdn.example.test",
            "--cdn-hosts=extra-cdn.example.test",
        ],
    )
    .await;
    assert!(
        server.startup_logs.contains("cdn.example.test")
            && server.startup_logs.contains("extra-cdn.example.test"),
        "expected CDN hosts in startup logs:\n{}",
        server.startup_logs
    );
    let addr = server.addr;
    tokio::task::spawn_blocking(move || assert_upload_and_cdn_fetch(addr, access))
        .await
        .expect("blocking HTTP assertions");
    server.stop().await;
}

#[sqlx::test(migrations = false)]
async fn private_assets_survive_import_and_require_a_bearer_on_every_host(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);
    let access = |dataset: &str, extra: &[&str]| {
        let mut args = vec!["assets", "access", "--project", "p1", "--dataset", dataset];
        args.extend(extra);
        run(&url, &args)
    };
    let check = |extra: &[&str], expected: &str| {
        let out = access("d1", extra);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(text(&out.stdout).trim(), expected);
    };
    check(&[], "public");
    for extra in [&[][..], &["--set", "private"]] {
        let missing = access("missing", extra);
        assert!(!missing.status.success());
        assert!(text(&missing.stderr).contains("p1.missing"), "{missing:?}");
    }
    assert!(!access("d1", &["--set", "secret"]).status.success());
    check(&["--set", "private"], "private");
    let dir = export("{\"_id\":\"a\",\"_type\":\"t\"}\n");
    let imported = import_into(&url, dir.path(), "p1", "d1", &[]);
    assert!(imported.status.success(), "{imported:?}");
    check(&[], "private");
    check_hosts(&url, AssetAccess::Private).await;
    check(&["--set", "public"], "public");
    check(&[], "public");
}
