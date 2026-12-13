//! Who may upload and when the upload endpoint sheds or times out
//! (M4 Task A12 review): the `create` grant on a deduplicated asset, the
//! type check before any byte is read, the commit permit (429, as mutate)
//! and a request timeout that grows while the body streams at an honest
//! rate. Human review: authz and limits.

use std::sync::Arc;
use std::time::Duration;

use liberty_auth::{AnyOf, SessionAuthenticator, TokenAuthenticator};
use liberty_core::AuthLimits;
use liberty_store::{Store, StoreOptions};
use liberty_testkit::{TEST_LIMITS, TestResponse};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use crate::cdn::fixture::{Cdn, Setup, png};
use crate::data::lake::{ADMIN, HOST, issue, store, store_over};
use crate::grants_write::fixture::{create_role, session_for};

/// One chunk of the streamed upload: an eighth of a MiB.
const CHUNK: usize = 128 << 10;

/// The CDN over `store` whose callers are its sessions and its tokens,
/// as `liberty serve` runs it.
async fn session_cdn(store: Store, setup: Setup) -> Cdn {
    let sessions = SessionAuthenticator::new(store.clone(), &AuthLimits::DEFAULT);
    let tokens = TokenAuthenticator::new(store.catalog().clone(), &AuthLimits::DEFAULT);
    let auth = Arc::new(AnyOf::new(sessions, tokens));
    // Boxed: the server setup future is large (clippy::large_futures).
    Box::pin(Cdn::with(store, Setup { auth, ..setup })).await
}

/// A session of a new user with the new custom role `name`, whose grants
/// are `grants_json`: its `authorization` value.
async fn custom_session(cdn: &Cdn, name: &str, grants_json: &str) -> String {
    create_role(&cdn.store, name, name, grants_json).await;
    let user = format!("u-{name}");
    format!("Bearer {}", session_for(&cdn.store, &user, name).await)
}

/// An image upload of `body` into `p1.d1` with `query` as `authorization`.
async fn upload_as(cdn: &Cdn, authorization: &str, query: &str, body: &[u8]) -> TestResponse {
    let headers = [
        ("authorization", authorization),
        ("content-type", "image/png"),
    ];
    let path = format!("/v2021-06-07/assets/images/d1{query}");
    cdn.server.send("POST", HOST, &path, &headers, body).await
}

#[sqlx::test]
async fn dedupe_hit_still_needs_create_on_the_existing_document(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let cdn = session_cdn(store(pool, &connect, &[]).await, Setup::default()).await;
    let admin = format!("Bearer {}", issue(&cdn.store, "p1", "administrator").await);
    let bytes = png(8, 6);
    assert_eq!(upload_as(&cdn, &admin, "", &bytes).await.status, 200);
    let grants = r#"[{"filter":"_type == \"sanity.imageAsset\" && label == \"mine\"","permissions":["read","create"]}]"#;
    let labeller = custom_session(&cdn, "labeller", grants).await;
    // Its own asset passes; the administrator's (no `label`) does not.
    let own = upload_as(&cdn, &labeller, "?label=mine", &png(4, 4)).await;
    assert_eq!(own.status, 200, "{:?}", own.body);
    let response = upload_as(&cdn, &labeller, "", &bytes).await;
    assert_eq!(response.status, 403, "{:?}", response.body);
    assert_eq!(
        response.json()["error"]["type"],
        "insufficientPermissionsError"
    );
}

#[sqlx::test]
async fn create_grant_without_asset_type_is_403_before_the_body(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let cdn = session_cdn(store(pool, &connect, &[]).await, Setup::default()).await;
    let grants = r#"[{"filter":"_type == \"article\"","permissions":["read","create"]}]"#;
    let token = custom_session(&cdn, "writer", grants).await;
    // A 100 MiB body is announced and none of it sent: the answer comes
    // without it.
    let mut socket = TcpStream::connect(cdn.server.addr()).await.unwrap();
    let head = format!(
        "POST /v1/assets/images/d1 HTTP/1.1\r\nhost: {HOST}\r\nauthorization: {token}\r\n\
         content-type: image/png\r\ncontent-length: {}\r\n\r\n",
        100 << 20
    );
    socket.write_all(head.as_bytes()).await.unwrap();
    let mut answer = [0_u8; 12];
    let read = tokio::time::timeout(Duration::from_secs(10), socket.read_exact(&mut answer));
    read.await.expect("answered before the body").unwrap();
    assert_eq!(&answer, b"HTTP/1.1 403");
}

#[sqlx::test]
async fn upload_over_the_commit_limit_is_429(pool: PgPoolOptions, connect: PgConnectOptions) {
    let mut options: StoreOptions = StoreOptions::TEST;
    options.write.max_concurrent_commits_per_dataset = 0;
    let store = store_over(pool.connect_lazy_with(connect), &options, &[]).await;
    let cdn = Cdn::with(store, Setup::default()).await;
    let headers = [ADMIN, ("content-type", "image/png")];
    let path = "/v2021-06-07/assets/images/d1";
    let response = cdn
        .server
        .send("POST", HOST, path, &headers, png(8, 6))
        .await;
    assert_eq!(response.status, 429, "{:?}", response.body);
}

#[sqlx::test]
async fn upload_streaming_past_request_timeout_at_an_honest_rate_succeeds(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut http = TEST_LIMITS;
    http.request_timeout = Duration::from_millis(300);
    let setup = Setup {
        http,
        ..Setup::default()
    };
    let cdn = Cdn::with(store(pool, &connect, &[]).await, setup).await;
    // 1 MiB in 8 chunks over about 800 ms: each chunk earns an eighth of
    // `body_read.per_mib` (1 s by default), far more than it takes.
    let mut socket = TcpStream::connect(cdn.server.addr()).await.unwrap();
    let head = format!(
        "POST /v1/assets/files/d1 HTTP/1.1\r\nhost: {HOST}\r\nauthorization: {}\r\n\
         content-type: application/octet-stream\r\ncontent-length: {}\r\n\r\n",
        ADMIN.1,
        8 * CHUNK
    );
    socket.write_all(head.as_bytes()).await.unwrap();
    for chunk in 0..8_u8 {
        socket.write_all(&vec![chunk; CHUNK]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut answer = [0_u8; 12];
    let read = tokio::time::timeout(Duration::from_secs(10), socket.read_exact(&mut answer));
    read.await.expect("answered").unwrap();
    assert_eq!(&answer, b"HTTP/1.1 200");
}

#[sqlx::test]
async fn non_upload_route_keeps_the_fixed_request_timeout_with_a_large_body(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut http = TEST_LIMITS;
    http.request_timeout = Duration::from_millis(300);
    let setup = Setup {
        http,
        ..Setup::default()
    };
    let cdn = Cdn::with(store(pool, &connect, &[]).await, setup).await;
    // 2 MiB announced to mutate, 1 MiB sent at once (8 s of body
    // allowance), then nothing: the answer is the 504 at 300 ms, not one
    // after the allowance.
    let mut socket = TcpStream::connect(cdn.server.addr()).await.unwrap();
    let head = format!(
        "POST /v2021-06-07/data/mutate/d1 HTTP/1.1\r\nhost: {HOST}\r\nauthorization: {}\r\n\
         content-type: application/json\r\ncontent-length: {}\r\n\r\n",
        ADMIN.1,
        2 << 20
    );
    socket.write_all(head.as_bytes()).await.unwrap();
    socket.write_all(&vec![b' '; 1 << 20]).await.unwrap();
    let mut answer = [0_u8; 12];
    let read = tokio::time::timeout(Duration::from_secs(5), socket.read_exact(&mut answer));
    read.await.expect("answered at the fixed timeout").unwrap();
    assert_eq!(&answer, b"HTTP/1.1 504");
}
