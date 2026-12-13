//! `GET /projects` on the global host (task Q8, audit row
//! `api/projects-list-fanout`): what a caller is listed in comes from the
//! signed-in identity and one membership read, never from one
//! authentication per project of the instance. Every authentication the
//! request runs is recorded by [`Recording`]; the session and token caches
//! key their entries by (token, project), so "only `None` is ever
//! authenticated" also means the negative caches do not grow with the
//! instance's project count.

mod titles;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use http::StatusCode;
use liberty_api::AppStateBuilder;
use liberty_auth::{
    AuthFuture, Authenticator, Credentials, DataPlane, DevToken, DevTokenAuthenticator,
    ReachFuture, SessionAuthenticator, SessionToken, TokenAuthenticator, data_plane,
};
use liberty_core::{AuthLimits, ProjectId, Timestamp, UserId};
use liberty_store::{Catalog, NewProject, NewSession, NewUser, Store, StoreOptions};
use liberty_testkit::{TestServer, spawn_server};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use time::OffsetDateTime;

use crate::control::session::{self, BEARER, PROJECT, TOKEN};

/// Forwards to `inner` and records the project of every authentication.
#[derive(Debug)]
struct Recording<A> {
    inner: A,
    projects: Mutex<Vec<Option<ProjectId>>>,
}

impl<A: Authenticator> Authenticator for Recording<A> {
    fn authenticate<'a>(
        &'a self,
        project: Option<&'a ProjectId>,
        credentials: &'a Credentials,
    ) -> AuthFuture<'a> {
        self.projects.lock().unwrap().push(project.cloned());
        self.inner.authenticate(project, credentials)
    }

    fn reach<'a>(&'a self, credentials: &'a Credentials) -> ReachFuture<'a> {
        self.inner.reach(credentials)
    }
}

struct Fixture {
    server: TestServer,
    store: Store,
    auth: Arc<Recording<DataPlane<Store, Catalog>>>,
}

impl Fixture {
    /// Project `p1` (dev token valid there), served with the data plane's
    /// authenticator as `serve` composes it ([`data_plane`]), recorded.
    async fn start(pool: PgPoolOptions, connect: PgConnectOptions) -> Self {
        Self::configured(pool, connect, |state| state).await
    }

    async fn configured(
        pool: PgPoolOptions,
        connect: PgConnectOptions,
        configure: impl FnOnce(AppStateBuilder) -> AppStateBuilder,
    ) -> Self {
        let store =
            Store::from_pool(pool.connect_lazy_with(connect.clone()), StoreOptions::TEST).unwrap();
        let limits = AuthLimits::DEFAULT;
        let sessions = Arc::new(SessionAuthenticator::new(store.clone(), &limits));
        let dev = DevTokenAuthenticator::new(
            &DevToken::new(TOKEN.to_owned()).unwrap(),
            session::user(),
            BTreeSet::from([PROJECT.parse().unwrap()]),
        );
        let tokens =
            Arc::new(TokenAuthenticator::new(store.catalog().clone(), &limits).with_dev_token(dev));
        let auth = Arc::new(Recording {
            inner: data_plane(&sessions, &tokens),
            projects: Mutex::new(Vec::new()),
        });
        let state = session::seeded(PgPoolOptions::new(), connect, &[PROJECT])
            .await
            .auth(Arc::clone(&auth) as Arc<dyn Authenticator>);
        Self {
            server: spawn_server(configure(state).build().unwrap()).await,
            store,
            auth,
        }
    }

    /// Adds projects `q0`…`q{count-1}` (no member, no token valid there).
    async fn add_projects(&self, count: usize) {
        for index in 0..count {
            let project = NewProject {
                id: format!("q{index}").parse().unwrap(),
                organization: "default".parse().unwrap(),
                display_name: format!("Q {index}"),
                features: Vec::new(),
            };
            self.store.catalog().upsert_project(&project).await.unwrap();
        }
    }

    /// A user `id` with `role` in each of `projects`, and a live session
    /// token for it.
    async fn member(&self, id: &str, role: &str, projects: &[&str]) -> String {
        let user: UserId = id.parse().unwrap();
        let access = self.store.access();
        let email = format!("{id}@example.test");
        let new_user = NewUser {
            id: &user,
            email: &email,
            name: id,
            password_hash: None,
        };
        access.users().create(new_user).await.unwrap();
        for project in projects {
            let project: ProjectId = project.parse().unwrap();
            access
                .memberships()
                .upsert(&project, &user, role)
                .await
                .unwrap();
        }
        let token = SessionToken::generate();
        let expires_at = OffsetDateTime::now_utc() + time::Duration::HOUR;
        let session = NewSession {
            user: &user,
            token_sha256: &token.sha256(),
            expires_at: Timestamp::try_from(expires_at).unwrap(),
        };
        access.sessions().create(session).await.unwrap();
        format!("Bearer {}", token.expose())
    }

    /// `GET /projects` on the global host as `authorization`, and the
    /// projects every authentication of that request named.
    async fn list(&self, authorization: &str) -> (Value, Vec<Option<ProjectId>>) {
        self.auth.projects.lock().unwrap().clear();
        let response = self
            .server
            .request(
                "GET",
                "localhost",
                "/v2025-02-19/projects",
                &[("authorization", authorization)],
            )
            .await;
        assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
        let named = self.auth.projects.lock().unwrap().clone();
        (response.json(), named)
    }
}

fn ids(list: &Value) -> Vec<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|project| project["id"].as_str().unwrap())
        .collect()
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn projects_list_costs_constant_auth_lookups(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fx = Fixture::start(pool, connect).await;
    let alice = fx.member("u-alice", "editor", &[PROJECT]).await;
    let dev = BEARER.1;

    let (_, alice_one) = fx.list(&alice).await;
    let (_, dev_one) = fx.list(dev).await;
    fx.add_projects(49).await;
    let (alice_list, alice_fifty) = fx.list(&alice).await;
    let (dev_list, dev_fifty) = fx.list(dev).await;

    assert_eq!(ids(&alice_list), [PROJECT]);
    assert_eq!(ids(&dev_list), [PROJECT]);
    assert_eq!(alice_fifty.len(), alice_one.len(), "{alice_fifty:?}");
    assert_eq!(dev_fifty.len(), dev_one.len(), "{dev_fifty:?}");
    for named in [alice_fifty, dev_fifty] {
        assert!(named.iter().all(Option::is_none), "{named:?}");
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn projects_list_returns_only_member_projects_same_body(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = Fixture::start(pool, connect).await;
    fx.add_projects(3).await;
    let alice = fx.member("u-alice", "editor", &[PROJECT, "q2"]).await;
    fx.member("u-bob", "administrator", &[PROJECT, "q1"]).await;

    let (list, _) = fx.list(&alice).await;
    assert_eq!(ids(&list), [PROJECT, "q2"]);
    let mut one_by_one = Vec::new();
    for id in [PROJECT, "q2"] {
        let one = fx
            .server
            .request(
                "GET",
                &format!("{id}.localhost"),
                &format!("/v2025-02-19/projects/{id}"),
                &[("authorization", &alice)],
            )
            .await;
        assert_eq!(one.status, StatusCode::OK, "{id}: {:?}", one.body);
        one_by_one.push(one.json());
    }
    assert_eq!(list, json!(one_by_one));
    let members = list[0]["members"].as_array().unwrap();
    assert_eq!(members.len(), 2, "{members:?}");
}
