//! Sign-in, admission, revocation and the browser guard.

use std::time::Duration;

use liberty_store::PrincipalKind;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{
    HOST, SESSION, USER, credentials, issued_cookie, post, read_command, session, setup, start,
};
use crate::cli::harness::{prepare, url_of};

#[sqlx::test(migrations = false)]
async fn console_grants_no_access_before_membership_and_rechecks_after_revocation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, _guard, addr) = setup(pool, connect).await;
    let project = "p1".parse().unwrap();
    let user = USER.parse().unwrap();
    let members = store.access().memberships();
    let credentials = credentials();
    let denied = post(addr, "auth/login", &credentials, None);
    assert_eq!(denied.status(), 403);
    assert!(!denied.headers().contains_key("set-cookie"));
    members.upsert(&project, &user, "viewer").await.unwrap();
    let admins = store.access().instance_admins();
    admins.grant(PrincipalKind::User, USER, USER).await.unwrap();
    let login = post(addr, "auth/login", &credentials, None);
    let cookie = issued_cookie(&login);
    assert_eq!(
        read_command(addr, &login, "project.list")["result"][0]["id"],
        "p1"
    );
    assert!(admins.revoke(PrincipalKind::User, USER).await.unwrap());
    assert_eq!(session(addr, cookie).status(), 204);
    assert_eq!(
        post(addr, "commands/audit.list", "{}", Some(cookie)).status(),
        404
    );
    admins.grant(PrincipalKind::User, USER, USER).await.unwrap();
    assert!(members.remove(&project, &user).await.unwrap());
    assert_eq!(
        read_command(addr, &login, "project.list"),
        json!({"result":[]})
    );
    for project in ["p1", "missing"] {
        let input = json!({"project":project}).to_string();
        let mut hidden = post(addr, "commands/project.get", &input, Some(cookie));
        assert_eq!(hidden.status(), 404);
        assert_eq!(hidden.headers()[SESSION], login.headers()[SESSION]);
        assert_eq!(hidden.body_mut().read_to_string().unwrap(), "");
    }
    let events = read_command(addr, &login, "audit.list");
    assert_eq!(events["result"][0]["command"], "project.get", "{events}");
    assert_eq!(events["result"][0]["outcome"], "denied");
    assert_eq!(session(addr, cookie).status(), 204);
    assert!(admins.revoke(PrincipalKind::User, USER).await.unwrap());
    assert_eq!(session(addr, cookie).status(), 403);
    for path in ["commands/project.list", "commands/audit.list"] {
        assert_eq!(post(addr, path, "{}", Some(cookie)).status(), 403);
    }
}

#[sqlx::test(migrations = false)]
async fn sessions_change_on_login_and_logout_revokes_only_that_cookie(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, _guard, addr) = setup(pool, connect).await;
    store
        .access()
        .instance_admins()
        .grant(PrincipalKind::User, USER, USER)
        .await
        .unwrap();
    assert_eq!(
        post(
            addr,
            "auth/login",
            r#"{"email":"operator@example.com","password":"wrong"}"#,
            None
        )
        .status(),
        401
    );
    let first = post(addr, "auth/login", &credentials(), None);
    let cookie = issued_cookie(&first);
    let check = session(addr, cookie);
    assert_eq!(check.status(), 204);
    assert_eq!(check.headers()[SESSION], first.headers()[SESSION]);
    assert_eq!(session(addr, &format!("{cookie}; {cookie}")).status(), 400);
    let other = post(addr, "auth/login", &credentials(), None);
    let second = issued_cookie(&other);
    assert_ne!(other.headers()[SESSION], first.headers()[SESSION]);
    assert_eq!(
        post(addr, "commands/graphql.undeploy", "{}", Some(cookie)).status(),
        404
    );
    assert_eq!(
        post(addr, "commands/admin.bootstrap", "{}", Some(cookie)).status(),
        404
    );
    let logout = post(addr, "auth/logout", "", Some(cookie));
    assert_eq!(logout.status(), 204);
    assert!(
        logout.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    assert_eq!(session(addr, cookie).status(), 401);
    assert_eq!(session(addr, second).status(), 204);
    assert_eq!(
        post(addr, "commands/project.list", "{}", None).status(),
        401
    );
}

#[sqlx::test(migrations = false)]
async fn console_refuses_cross_origin_and_incomplete_browser_proofs(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = url_of(&connect);
    prepare(&db, &[]);
    let (_guard, addr) = start(&db).await;
    let origin = format!("https://{HOST}");
    for (host, site, requested_origin, proof) in [
        (
            "other.example.test",
            "same-origin",
            Some(origin.as_str()),
            true,
        ),
        (HOST, "same-site", Some(origin.as_str()), true),
        (
            HOST,
            "same-origin",
            Some("https://other.example.test"),
            true,
        ),
        (
            HOST,
            "same-origin",
            Some("http://console.example.test"),
            true,
        ),
        (HOST, "same-origin", None, true),
        (HOST, "same-origin", Some(origin.as_str()), false),
    ] {
        let mut req = ureq::post(&format!("http://{addr}/console/api/v1/auth/logout"))
            .header("Host", host)
            .header("Sec-Fetch-Site", site);
        if proof {
            req = req.header("X-Liberty-Console", "1");
        }
        if let Some(value) = requested_origin {
            req = req.header("Origin", value);
        }
        let reply = req
            .config()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(10)))
            .build()
            .send_empty()
            .unwrap();
        assert_eq!(reply.status(), 403);
        assert_eq!(reply.headers()["cache-control"], "private, no-store");
        assert!(!reply.headers().contains_key("access-control-allow-origin"));
        assert!(!reply.headers().contains_key("set-cookie"));
    }
}
