//! Shared database + password-login test fixture for `control::login`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use http::StatusCode;
use liberty_api::{AppState, CorsPolicy, PasswordLogin, TrustedProxies};
use liberty_auth::{
    AnyOf, Authenticator, DevLogin, DevToken, DevTokenAuthenticator, Password,
    SessionAuthenticator, hash_password,
};
use liberty_core::{AuthLimits, ProjectId, UserId};
use liberty_store::{ExternalIdentity, NewUser, Store, StoreOptions};
use liberty_testkit::{TestServer, builder_with_store, spawn_server};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::auth::header;
use super::super::session::{self, HOST, PROJECT, STUDIO, TOKEN};

pub(super) const ALICE_ID: &str = "u-alice";
pub(super) const ALICE_EMAIL: &str = "alice@example.test";
pub(super) const ALICE_PASSWORD: &str = "correct-horse-battery-staple";

pub(super) const BOB_ID: &str = "u-bob";
pub(super) const BOB_EMAIL: &str = "bob@example.test";
pub(super) const BOB_PASSWORD: &str = "another-strong-password-42";

pub(super) fn form_body(pairs: &[(&str, &str)]) -> String {
    let mut ser = form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.finish()
}

pub(super) struct LoginFixture {
    pub(super) server: TestServer,
    pub(super) store: Store,
    pub(super) clock: Arc<Mutex<Instant>>,
}

impl LoginFixture {
    pub(super) async fn start(
        pool: PgPoolOptions,
        connect: PgConnectOptions,
        limits: AuthLimits,
    ) -> Self {
        Self::with_provider(pool, connect, limits, None).await
    }

    pub(super) async fn with_provider(
        pool: PgPoolOptions,
        connect: PgConnectOptions,
        limits: AuthLimits,
        provider: Option<liberty_auth::OidcProvider>,
    ) -> Self {
        let store =
            Store::from_pool(pool.connect_lazy_with(connect.clone()), StoreOptions::TEST).unwrap();
        // Seed projects `p1` and `p2` via the shared control-plane helper.
        drop(session::seeded(PgPoolOptions::new(), connect, &[PROJECT, "p2"]).await);

        let clock = Arc::new(Mutex::new(Instant::now()));
        let clock_clone = Arc::clone(&clock);
        let sessions = Arc::new(
            SessionAuthenticator::new(store.clone(), &limits)
                .with_clock(move || *clock_clone.lock().unwrap()),
        );
        let dev_token = DevToken::new(TOKEN.to_owned()).unwrap();
        let dev_auth = DevTokenAuthenticator::new(
            &dev_token,
            session::user(),
            BTreeSet::from([PROJECT.parse().unwrap()]),
        );
        let auth: Arc<dyn Authenticator> = Arc::new(AnyOf::new(Arc::clone(&sessions), dev_auth));
        let mut password_login = PasswordLogin::new(Arc::clone(&sessions), limits).unwrap();
        if let Some(provider) = provider {
            password_login = password_login.with_oidc(provider);
        }

        let state: AppState = builder_with_store(store.clone())
            .auth(auth)
            .management(&liberty_core::Limits::DEFAULT)
            .unwrap()
            .dev_login(Some(DevLogin::new(dev_token, &session::login_secret())))
            .password_login(Some(password_login))
            .trusted_proxies(TrustedProxies::new(["127.0.0.1".parse().unwrap()]))
            .cors(CorsPolicy::Allowlist(BTreeMap::from([(
                PROJECT.parse::<ProjectId>().unwrap(),
                BTreeSet::from([STUDIO.parse::<liberty_core::Origin>().unwrap()]),
            )])))
            .build()
            .unwrap();
        let server = spawn_server(state).await;
        Self {
            server,
            store,
            clock,
        }
    }

    pub(super) async fn linked_user(&self, issuer: &str, subject: &str) {
        let user = ALICE_ID.parse().unwrap();
        let access = self.store.access();
        access
            .users()
            .create(NewUser {
                id: &user,
                email: ALICE_EMAIL,
                name: "Alice",
                password_hash: None,
            })
            .await
            .unwrap();
        let external = ExternalIdentity::new(issuer, subject).unwrap();
        access
            .users()
            .link_identity(&user, &external)
            .await
            .unwrap();
        self.add_member(PROJECT, ALICE_ID, "viewer").await;
    }

    pub(super) async fn create_user(&self, id: &str, email: &str, name: &str, password: &str) {
        let user_id: UserId = id.parse().unwrap();
        let pw = Password::new(password).unwrap();
        let hash = hash_password(&pw, &AuthLimits::DEFAULT).unwrap();
        self.store
            .access()
            .users()
            .create(NewUser {
                id: &user_id,
                email,
                name,
                password_hash: Some(hash.as_str()),
            })
            .await
            .unwrap();
    }

    pub(super) async fn add_member(&self, project: &str, user_id: &str, role: &str) {
        let project_id: ProjectId = project.parse().unwrap();
        let uid: UserId = user_id.parse().unwrap();
        self.store
            .access()
            .memberships()
            .upsert(&project_id, &uid, role)
            .await
            .unwrap();
    }

    /// Logs in `email`/`password` via `POST /auth/login/password` and exchanges
    /// the returned `sid` for a Bearer session token.
    pub(super) async fn login_and_fetch_token(&self, email: &str, password: &str) -> String {
        let body = form_urlencoded::Serializer::new(String::new())
            .append_pair("email", email)
            .append_pair("password", password)
            .append_pair("origin", STUDIO)
            .append_pair("type", "dual")
            .finish();
        let post = self
            .server
            .send(
                "POST",
                HOST,
                "/v2026-11-24/auth/login/password",
                &[("content-type", "application/x-www-form-urlencoded")],
                &body,
            )
            .await;
        assert_eq!(post.status, StatusCode::SEE_OTHER, "{:?}", post.body);
        let location = header(&post, "location").expect("Location header");
        let sid = location
            .strip_prefix(&format!("{STUDIO}#sid="))
            .unwrap_or_else(|| panic!("unexpected Location: {location}"));
        let fetch = self
            .server
            .get(HOST, &format!("/v2026-11-24/auth/fetch?sid={sid}"))
            .await;
        assert_eq!(fetch.status, StatusCode::OK, "{:?}", fetch.body);
        fetch.json()["token"].as_str().unwrap().to_owned()
    }
}
