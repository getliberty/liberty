//! The console router in process over a real store, and a signed-in
//! operator who posts with the browser proofs the guard requires.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use http::{Request, StatusCode};
use http_body_util::BodyExt as _;
use liberty_auth::{Password, PasswordAuthenticator, hash_password};
use liberty_core::{AuthLimits, ClientAddress, Limits};
use liberty_manage::{ConsoleAuth, Service};
use liberty_store::{NewUser, PrincipalKind, Store};
use serde_json::Value;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tower::ServiceExt as _;

use crate::data::lake::store;

const HOST: &str = "console.example.test";
const EMAIL: &str = "operator@example.com";
const PASSWORD: &str = "test operator password";
pub(super) const USER: &str = "operator";

/// The console router and the session cookie of the signed-in operator.
pub(crate) struct Console {
    router: Router,
    cookie: String,
    /// The test database, for a test's own reads and setup.
    pub(crate) raw: PgPool,
    /// The store the console runs on, for a data plane over the same rows.
    pub(crate) store: Store,
}

/// A response's status and JSON body (`Null` when empty).
pub(crate) struct Reply {
    pub(crate) status: StatusCode,
    pub(crate) body: Value,
}

impl Console {
    /// Migrates and seeds `p1`, makes the operator an instance administrator
    /// with `role` in `p1`, and signs in.
    pub(crate) async fn signed_in(
        pool: PgPoolOptions,
        connect: &PgConnectOptions,
        role: &str,
    ) -> Self {
        Self::signed_in_with(pool, connect, role, |service| service).await
    }

    /// As [`Console::signed_in`], over the service `configure` makes of
    /// the default one (a key file, say).
    pub(crate) async fn signed_in_with(
        pool: PgPoolOptions,
        connect: &PgConnectOptions,
        role: &str,
        configure: impl FnOnce(Service) -> Service,
    ) -> Self {
        let mut console = Self::signed_out(pool, connect, configure).await;
        let access = console.store.access();
        let (project, user) = ("p1".parse().unwrap(), USER.parse().unwrap());
        access
            .memberships()
            .upsert(&project, &user, role)
            .await
            .unwrap();
        let admins = access.instance_admins();
        admins.grant(PrincipalKind::User, USER, USER).await.unwrap();
        console.login().await;
        console
    }

    /// The same account before any grants or cookies have been issued.
    pub(super) async fn signed_out(
        pool: PgPoolOptions,
        connect: &PgConnectOptions,
        configure: impl FnOnce(Service) -> Service,
    ) -> Self {
        let store = store(pool, connect, &[]).await;
        Self::account(&store, USER, EMAIL).await;
        let limits = Limits::DEFAULT;
        let service = configure(Service::for_store(&store, limits.management).unwrap());
        let passwords = Arc::new(PasswordAuthenticator::new(limits.auth).unwrap());
        let auth = ConsoleAuth::new(store.clone(), passwords);
        let router = liberty_api::console_router(
            HOST.parse().unwrap(),
            auth,
            service,
            &limits,
            &liberty_api::telemetry::Telemetry::disabled(),
        );
        let raw = PgPool::connect_with(connect.clone()).await.unwrap();
        Self {
            router,
            cookie: String::new(),
            raw,
            store,
        }
    }

    pub(super) async fn account(store: &Store, id: &str, email: &str) {
        let hash = hash_password(&Password::new(PASSWORD).unwrap(), &AuthLimits::DEFAULT).unwrap();
        let access = store.access();
        let user = NewUser {
            id: &id.parse().unwrap(),
            email,
            name: id,
            password_hash: Some(hash.as_str()),
        };
        access.users().create(user).await.unwrap();
    }

    pub(super) async fn accept(&self, email: &str, code: &str) -> http::Response<Body> {
        let login =
            serde_json::json!({"email": email, "password": PASSWORD, "invitationCode": code});
        self.send("auth/login", &login).await
    }

    pub(super) async fn attempt_login(&self) -> http::Response<Body> {
        let login = serde_json::json!({"email": EMAIL, "password": PASSWORD});
        self.send("auth/login", &login).await
    }

    pub(super) async fn login(&mut self) {
        let response = self.attempt_login().await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let set = response.headers()["set-cookie"].to_str().unwrap();
        set.split_once(';').unwrap().0.clone_into(&mut self.cookie);
    }

    pub(super) async fn send(&self, path: &str, body: &Value) -> http::Response<Body> {
        let mut request = Request::post(format!("/console/api/v1/{path}"))
            .header("host", HOST)
            .header("origin", format!("https://{HOST}"))
            .header("sec-fetch-site", "same-origin")
            .header("x-liberty-console", "1")
            .header("content-type", "application/json");
        if !self.cookie.is_empty() {
            request = request.header("cookie", &self.cookie);
        }
        let mut request = request.body(Body::from(body.to_string())).unwrap();
        let local = ClientAddress::of(IpAddr::V4(Ipv4Addr::LOCALHOST));
        request.extensions_mut().insert(local);
        self.router.clone().oneshot(request).await.unwrap()
    }

    /// Posts `body`, a destructive command `name` without an answer: the
    /// answer to its 409 question, as the person would type it, after
    /// checking the question names `subject` at `place`.
    pub(crate) async fn answer_for(
        &self,
        name: &str,
        body: &Value,
        (subject, place): (&str, &str),
    ) -> Value {
        let asked = self.command(name, body).await;
        assert_eq!(asked.status, StatusCode::CONFLICT, "{}", asked.body);
        let question = &asked.body["confirmation"];
        assert_eq!(question["command"], name);
        assert_eq!(question["subject"], subject);
        assert_eq!(question["place"], place);
        serde_json::json!({"subject": subject, "identity": question["identity"]})
    }

    /// Posts `body` to command `name` as the signed-in operator.
    pub(crate) async fn command(&self, name: &str, body: &Value) -> Reply {
        let response = self.send(&format!("commands/{name}"), body).await;
        let status = response.status();
        assert_eq!(response.headers()["cache-control"], "private, no-store");
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("console command response must be JSON")
        };
        Reply { status, body }
    }
}
