//! Console writes through the real listener, as the browser sends them
//! behind the TLS proxy: an administrator invites and revokes with the
//! session cookie and a confirmation round trip; a cross-origin write and
//! a session without the project grant change nothing.

use std::net::SocketAddr;
use std::time::Duration;

use liberty_store::Store;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{ChildGuard, HOST, USER, credentials, issued_cookie, post, setup};

fn write(addr: SocketAddr, command: &str, body: &Value, cookie: &str) -> (u16, Value) {
    let path = format!("commands/{command}");
    let mut response = post(addr, &path, &body.to_string(), Some(cookie));
    let text = response.body_mut().read_to_string().unwrap();
    let json = if text.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).expect("Console response must be JSON")
    };
    (response.status().as_u16(), json)
}

/// The statuses of `p1`'s invitations, as the console lists them.
fn statuses(addr: SocketAddr, cookie: &str) -> Vec<Value> {
    let (status, listed) = write(addr, "invite.list", &json!({"project": "p1"}), cookie);
    assert_eq!(status, 200, "{listed}");
    let all = listed["result"].as_array().unwrap();
    all.iter()
        .map(|invitation| invitation["status"].clone())
        .collect()
}

/// An administrator of `p1`, signed in.
async fn administrator(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) -> (Store, SocketAddr, String, ChildGuard) {
    let (store, guard, addr) = setup(pool, connect).await;
    let access = store.access();
    let (project, user) = ("p1".parse().unwrap(), USER.parse().unwrap());
    access
        .memberships()
        .upsert(&project, &user, "administrator")
        .await
        .unwrap();
    let login = post(addr, "auth/login", &credentials(), None);
    let cookie = issued_cookie(&login).to_owned();
    (store, addr, cookie, guard)
}

fn invite() -> Value {
    json!({"input": {"project": "p1", "email": "ann@example.test", "role": "viewer"}})
}

#[sqlx::test(migrations = false)]
async fn console_invites_and_revokes_with_the_session_cookie(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (_store, addr, cookie, _guard) = administrator(pool, connect).await;
    let (status, created) = write(addr, "invite.create", &invite(), &cookie);
    assert_eq!(status, 200, "{created}");
    assert_eq!(created["result"]["code"].as_str().unwrap().len(), 64);
    let id = created["result"]["invitation"]["id"].as_str().unwrap();
    let revoke = json!({"input": {"project": "p1", "invite": id}});
    let (status, asked) = write(addr, "invite.revoke", &revoke, &cookie);
    assert_eq!(status, 409, "{asked}");
    let question = &asked["confirmation"];
    assert_eq!(
        (&question["subject"], &question["place"]),
        (&json!(id), &json!("p1"))
    );
    assert_eq!(statuses(addr, &cookie), [json!("pending")]);
    let mut confirmed = revoke.clone();
    confirmed["confirm"] = json!({"subject": id, "identity": question["identity"]});
    let (status, revoked) = write(addr, "invite.revoke", &confirmed, &cookie);
    assert_eq!((status, revoked), (200, json!({"result": null})));
    assert_eq!(statuses(addr, &cookie), [json!("revoked")]);
}

#[sqlx::test(migrations = false)]
async fn console_writes_need_the_same_origin_and_current_project_grant(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, addr, cookie, _guard) = administrator(pool, connect).await;
    for (origin, site) in [
        ("https://evil.example.test", "cross-site"),
        ("https://evil.example.test", "same-origin"),
        (&*format!("http://{HOST}"), "same-origin"),
    ] {
        let forged = ureq::post(&format!(
            "http://{addr}/console/api/v1/commands/invite.create"
        ))
        .header("Host", HOST)
        .header("Origin", origin)
        .header("Sec-Fetch-Site", site)
        .header("X-Liberty-Console", "1")
        .header("Content-Type", "application/json")
        .header("Cookie", &cookie)
        .config()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .send(invite().to_string())
        .unwrap();
        assert_eq!(forged.status(), 403, "{origin} {site}");
    }
    let members = store.access().memberships();
    let (project, user) = ("p1".parse().unwrap(), USER.parse().unwrap());
    members.upsert(&project, &user, "viewer").await.unwrap();
    let (status, body) = write(addr, "invite.create", &invite(), &cookie);
    assert_eq!((status, body), (404, Value::Null));
    members
        .upsert(&project, &user, "administrator")
        .await
        .unwrap();
    assert_eq!(
        statuses(addr, &cookie),
        Vec::<Value>::new(),
        "nothing was issued"
    );
}
