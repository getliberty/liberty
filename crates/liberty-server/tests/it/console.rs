//! Exercise the real isolated console listener with a local database:
//! sessions and the browser guard (`session`), writes (`writes`) and the app
//! it serves (`app`).

mod app;
mod session;
mod writes;
use std::net::SocketAddr;
use std::time::Duration;

use liberty_auth::{Password, hash_password};
use liberty_core::AuthLimits;
use liberty_store::{NewUser, Store, StoreOptions};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::process::Command;

pub(crate) use crate::background::harness::ChildGuard;
use crate::background::harness::free_loopback_addr;
use crate::cli::harness::{prepare, url_of};

const HOST: &str = "console.example.test";
const PASSWORD: &str = "test operator password";
const EMAIL: &str = "operator@example.com";
const USER: &str = "operator";

pub(crate) fn command(db: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_liberty"));
    command
        .env_clear()
        .env("LIBERTY_DATABASE_URL", db)
        .arg("console")
        .kill_on_drop(true);
    command
}

async fn start(db: &str) -> (ChildGuard, SocketAddr) {
    start_with(command(db)).await
}

pub(crate) async fn start_with(mut command: Command) -> (ChildGuard, SocketAddr) {
    let addr = free_loopback_addr();
    let mut child = command
        .args(["--http", &addr.to_string(), "--host", HOST])
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(exit) = child.try_wait().unwrap() {
                panic!("console exited before listening: {exit}");
            }
            if tokio::net::TcpStream::connect(addr).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    (ChildGuard(Some(child)), addr)
}

pub(crate) const PRIVATE_ID: &str = "private-identifier";

pub(crate) fn post(
    addr: SocketAddr,
    path: &str,
    data: &str,
    cookie: Option<&str>,
) -> ureq::http::Response<ureq::Body> {
    let mut request = ureq::post(&format!("http://{addr}/console/api/v1/{path}"))
        .header("X-Request-ID", PRIVATE_ID)
        .header("Host", HOST)
        .header("Origin", format!("https://{HOST}"))
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Liberty-Console", "1");
    if !data.is_empty() {
        request = request.header("Content-Type", "application/json");
    }
    if let Some(value) = cookie {
        request = request.header("Cookie", value);
    }
    request
        .config()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .send(data)
        .unwrap()
}

const SESSION: &str = "x-liberty-session";
type Response = ureq::http::Response<ureq::Body>;

async fn setup(pool: PgPoolOptions, connect: PgConnectOptions) -> (Store, ChildGuard, SocketAddr) {
    let db = url_of(&connect);
    prepare(&db, &["p1"]);
    let store = Store::from_pool(pool.connect_lazy_with(connect), StoreOptions::TEST).unwrap();
    let hash = hash_password(&Password::new(PASSWORD).unwrap(), &AuthLimits::DEFAULT).unwrap();
    store
        .access()
        .users()
        .create(NewUser {
            id: &USER.parse().unwrap(),
            email: EMAIL,
            name: USER,
            password_hash: Some(hash.as_str()),
        })
        .await
        .unwrap();
    let (guard, addr) = start(&db).await;
    (store, guard, addr)
}

fn session(addr: SocketAddr, cookie: &str) -> Response {
    ureq::get(&format!("http://{addr}/console/api/v1/auth/session"))
        .header("Host", HOST)
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Liberty-Console", "1")
        .header("Cookie", cookie)
        .config()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .call()
        .unwrap()
}

fn credentials() -> String {
    json!({"email":EMAIL,"password":PASSWORD}).to_string()
}

fn issued_cookie(login: &Response) -> &str {
    assert_eq!(login.status(), 204);
    assert_eq!(login.headers()["cache-control"], "private, no-store");
    let set = login.headers()["set-cookie"].to_str().unwrap();
    assert!(set.starts_with("__Host-"));
    for attribute in ["Path=/", "HttpOnly", "Secure", "SameSite=Strict"] {
        assert!(set.split("; ").any(|part| part == attribute));
    }
    assert!(!set.contains("Domain="));
    let cookie = set.split_once(';').unwrap().0;
    assert_eq!(
        login.headers()["x-liberty-version"],
        env!("CARGO_PKG_VERSION")
    );
    let tag = login.headers()[SESSION].to_str().unwrap();
    assert_eq!(tag.len(), 64);
    assert!(tag.bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(!cookie.contains(tag));
    cookie
}

fn read_command(addr: SocketAddr, login: &Response, command: &str) -> serde_json::Value {
    let cookie = issued_cookie(login);
    let mut response = post(addr, &format!("commands/{command}"), "{}", Some(cookie));
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()[SESSION], login.headers()[SESSION]);
    assert_eq!(response.headers()["cache-control"], "private, no-store");
    serde_json::from_str(&response.body_mut().read_to_string().unwrap()).unwrap()
}
