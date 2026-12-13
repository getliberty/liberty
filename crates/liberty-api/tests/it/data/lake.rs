//! A server over a real database (`#[sqlx::test]`: a fresh database per
//! test on the dev compose PostgreSQL), with one project `p1`, its public
//! dataset `d1`, and a token that authenticates as an administrator.

use std::sync::Arc;
use std::time::Duration;

use liberty_api::{AdmissionGates, AppStateBuilder, GateKind, PoolPartition};
use liberty_auth::{
    AuthError, AuthFuture, Authenticator, Credentials, Identity, ProjectReach, ReachFuture, Role,
    TokenAuthenticator, User,
};
use liberty_core::{AclMode, AuthLimits, DatasetScope, Limits, ProjectId};
use liberty_store::{DocumentBody, NewProject, Store, StoreOptions};
use liberty_testkit::{
    TEST_LIMITS, TestServer, builder_with_store, seed_robot_token, spawn_server,
};
use liberty_wire::hosts::LOCAL_API_SUFFIX;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

/// The project host of `p1`.
pub(crate) const HOST: &str = "p1.localhost";

/// The global API host (no project): the local suffix itself.
pub(crate) const GLOBAL_HOST: &str = LOCAL_API_SUFFIX;

/// The `Authorization` header of the administrator.
pub(crate) const ADMIN: (&str, &str) = ("authorization", "Bearer admin-token");

/// One token of [`TestTokens`]: the user it proves, valid for `project`
/// only (as a real token is: the project the request addresses must be
/// its own) or, with `None`, for any project.
#[derive(Debug)]
pub(crate) struct TestToken {
    pub token: &'static str,
    pub project: Option<&'static str>,
    pub user: &'static str,
}

/// `admin-token`: an administrator of any project.
pub(crate) const ADMIN_TOKEN: TestToken = TestToken {
    token: "admin-token",
    project: None,
    user: "admin",
};

/// `admin-token`, valid for `p1` only.
pub(crate) const P1_ADMIN: TestToken = TestToken {
    project: Some("p1"),
    ..ADMIN_TOKEN
};

/// The test authenticator: a table of tokens. No header is anonymous;
/// any other token, or one used for another project, is refused.
/// Every token is an administrator; the project tokens of other roles are
/// tested over the real token table (`write_access.rs`).
#[derive(Debug)]
pub(crate) struct TestTokens(pub &'static [TestToken]);

impl Authenticator for TestTokens {
    fn authenticate<'a>(
        &'a self,
        project: Option<&'a ProjectId>,
        credentials: &'a Credentials,
    ) -> AuthFuture<'a> {
        Box::pin(std::future::ready(self.identity(project, credentials)))
    }

    /// This double lists no projects, although `ADMIN_TOKEN` is valid in
    /// every project, which no production authenticator is (see
    /// `ProjectReach`): `GET /projects` is tested over the production
    /// composition (`control/projects/list.rs`), never over this double.
    fn reach<'a>(&'a self, _credentials: &'a Credentials) -> ReachFuture<'a> {
        Box::pin(std::future::ready(Ok(ProjectReach::Nowhere)))
    }
}

impl TestTokens {
    fn identity(
        &self,
        project: Option<&ProjectId>,
        credentials: &Credentials,
    ) -> Result<Identity, AuthError> {
        let Credentials::Bearer(token) = credentials else {
            return Ok(Identity::anonymous());
        };
        let found = self.0.iter().find(|known| known.token == token);
        let Some(known) = found else {
            return Err(AuthError::SessionNotFound);
        };
        let valid_here = known
            .project
            .is_none_or(|own| project.map(ProjectId::as_str) == Some(own));
        if !valid_here {
            return Err(AuthError::SessionNotFound);
        }
        Ok(Identity {
            user: Some(User::dev(
                known.user,
                known.user,
                format!("{}@example.test", known.user),
                "test",
            )),
            role: Role::Administrator,
            role_names: [].into(),
        })
    }
}

/// The query slots of a test server over a pool of `pool` connections
/// (`liberty_api::PoolPartition` under `TEST_LIMITS`' export cap).
pub(crate) fn query_slots(pool: u32) -> usize {
    PoolPartition::of(pool, TEST_LIMITS.max_concurrent_exports)
        .queries()
        .get()
}

/// How long a request waits on a pool a test exhausts on purpose
/// ([`exhaustible_pool`]) before it is refused (503). sqlx runs every
/// connect of a pool under the pool's acquire timeout, setup and the
/// connections a test holds included: a tight timeout (a second) fails
/// them when connecting is slow on a loaded machine, before the refusal
/// under test happens (seen at load 90+: `store.migrate()` timed out on a
/// 1 s pool), so do not tighten it back to make these tests faster. Half
/// the request timeout is the longest wait at which the refusal is still
/// the pool's 503, not the request deadline's 504.
pub(crate) const EXHAUSTED_POOL_WAIT: Duration = match TEST_LIMITS.request_timeout.checked_div(2) {
    Some(wait) => wait,
    None => panic!("a request timeout divides by two"),
};

/// A pool of `size` connections for a test that holds all of them to see
/// the next request refused: acquires wait [`EXHAUSTED_POOL_WAIT`].
pub(crate) fn exhaustible_pool(
    pool: PgPoolOptions,
    connect: &PgConnectOptions,
    size: u32,
) -> PgPool {
    pool.max_connections(size)
        .acquire_timeout(EXHAUSTED_POOL_WAIT)
        .connect_lazy_with(connect.clone())
}

/// A migrated store with `p1.d1` holding `docs` (JSON texts).
pub(crate) async fn store(pool: PgPoolOptions, connect: &PgConnectOptions, docs: &[&str]) -> Store {
    store_over(
        pool.connect_lazy_with(connect.clone()),
        &StoreOptions::TEST,
        docs,
    )
    .await
}

/// [`store`] over `pool` (a fresh one, sized by the test) with `options`.
pub(crate) async fn store_over(pool: PgPool, options: &StoreOptions, docs: &[&str]) -> Store {
    let store = Store::from_pool(pool, *options).unwrap();
    store.migrate().await.unwrap();
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            "p1".parse().unwrap(),
            "P1".to_owned(),
        ))
        .await
        .unwrap();
    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    };
    store
        .catalog()
        .create_dataset(&scope, AclMode::Public, None, "admin")
        .await
        .unwrap();
    if !docs.is_empty() {
        let handle = store.dataset(&scope).await.unwrap();
        let bodies: Vec<Result<_, std::convert::Infallible>> = docs
            .iter()
            .map(|text| Ok(DocumentBody::from_json((*text).to_owned()).unwrap()))
            .collect();
        store.import(&handle, bodies, "seed").await.unwrap();
    }
    store
}

/// Creates dataset `at` with `acl`, and its project (in the default
/// organization) when it does not exist yet.
pub(crate) async fn dataset_in(store: &Store, at: &DatasetScope, acl: AclMode) {
    let project = NewProject::in_default_organization(at.project.clone(), at.project.to_string());
    let catalog = store.catalog();
    catalog.upsert_project(&project).await.unwrap();
    catalog
        .create_dataset(at, acl, None, "admin")
        .await
        .unwrap();
}

/// A server over `store` that knows the administrator token.
pub(crate) async fn server(store: Store) -> TestServer {
    server_with(store, |state| state).await
}

/// [`server`] with its state changed by `configure` (other bounds).
pub(crate) async fn server_with(
    store: Store,
    configure: impl FnOnce(AppStateBuilder) -> AppStateBuilder,
) -> TestServer {
    server_with_gates(store, configure).await.0
}

/// A [`server_with`] configuration: the management pipeline bound, with
/// no key file.
pub(crate) fn managed(state: AppStateBuilder) -> AppStateBuilder {
    state.management(&Limits::DEFAULT).unwrap()
}

/// [`server_with`], and its admission gates (to wait on a slot being
/// held: [`wait_for_in_use`]).
pub(crate) async fn server_with_gates(
    store: Store,
    configure: impl FnOnce(AppStateBuilder) -> AppStateBuilder,
) -> (TestServer, AdmissionGates) {
    let state = builder_with_store(store).auth(Arc::new(TestTokens(&[ADMIN_TOKEN])));
    let state = configure(state).build().unwrap();
    let gates = state.admission_gates();
    (spawn_server(state).await, gates)
}

/// Waits (at most 5 s, else panics) until `kind` has `target` slots held.
pub(crate) async fn wait_for_in_use(gates: &AdmissionGates, kind: GateKind, target: usize) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let current = gates
                .snapshots()
                .into_iter()
                .find(|snap| snap.gate == kind)
                .map(|snap| snap.in_use)
                .unwrap();
            if current == target {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("gate {kind:?} never reached in_use={target}"));
}

/// A server over `store` whose tokens are the project tokens of its token
/// table (`TokenAuthenticator`), with the management pipeline bound, as
/// `liberty serve` runs it.
pub(crate) async fn token_server(store: Store) -> TestServer {
    let auth = TokenAuthenticator::new(store.catalog().clone(), &AuthLimits::DEFAULT);
    let state = builder_with_store(store)
        .auth(Arc::new(auth))
        .management(&Limits::DEFAULT)
        .unwrap();
    spawn_server(state.build().unwrap()).await
}

/// A new token with `role` (`administrator`, `editor` or `viewer`) in
/// `project`, seeded straight in the store.
pub(crate) async fn issue(store: &Store, project: &str, role: &str) -> String {
    let (_, token) = seed_robot_token(store, &project.parse().unwrap(), role, role).await;
    token.expose().to_owned()
}
