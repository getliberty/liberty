//! Spy-port test proving [`PrincipalResolver::resolve`] loads memberships
//! once per request and [`Service::run`] reuses them without re-querying.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures_util::future::{BoxFuture, ready};
use liberty_auth::{Credentials, token_sha256};
use liberty_core::{AuthLimits, ManagementLimits, Timestamp};
use liberty_manage::{
    CallContext, ClientKey, CredentialSource, MembershipSource, Memberships, Mode, Outcome,
    Presented, Principal, PrincipalResolver, ProjectRole, RequestId, ResolveError, Service,
    projects,
};
use liberty_store::{Store, StoreError};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{FakeWrite, Lake, project_member, robot};

use crate::fake::OPTIONS;

struct SpyCredentials {
    expected_digest: [u8; 32],
    principal: Principal,
    calls: AtomicUsize,
}

impl CredentialSource for SpyCredentials {
    fn authenticate_digest<'a>(
        &'a self,
        sha256: &'a [u8; 32],
        _now: Timestamp,
    ) -> BoxFuture<'a, Result<Option<Presented>, StoreError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let found = (*sha256 == self.expected_digest).then(|| self.principal.clone().into());
        Box::pin(ready(Ok(found)))
    }
}

struct SpyMemberships {
    memberships: Memberships,
    calls: AtomicUsize,
}

impl MembershipSource for SpyMemberships {
    fn memberships<'a>(
        &'a self,
        _principal: &'a Principal,
    ) -> BoxFuture<'a, liberty_manage::Result<Memberships>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(ready(Ok(self.memberships.clone())))
    }
}

#[tokio::test]
async fn resolver_applies_the_robot_ceiling_to_custom_membership_sources() {
    let token = "custom-source-test-token";
    let memberships = Arc::new(SpyMemberships {
        memberships: project_member("p1", &[ProjectRole::Developer, ProjectRole::Viewer]),
        calls: AtomicUsize::new(0),
    });
    let user = Principal::User("alice".parse().unwrap());
    for (principal, effective) in [
        (user, ProjectRole::Developer),
        (robot("machine"), ProjectRole::Editor),
    ] {
        let credentials = Arc::new(SpyCredentials {
            expected_digest: token_sha256(token),
            principal,
            calls: AtomicUsize::new(0),
        });
        let resolver =
            PrincipalResolver::new(credentials, memberships.clone(), &AuthLimits::DEFAULT);
        let caller = resolver
            .resolve(&Credentials::Bearer(token.to_owned()))
            .await
            .unwrap();
        assert_eq!(
            caller.memberships().projects[0].roles,
            [effective, ProjectRole::Viewer]
        );
    }
    assert_eq!(memberships.calls.load(Ordering::SeqCst), 2);
}

#[sqlx::test(migrations = false)]
async fn principal_resolves_memberships_once_and_a_change_rereads_them(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool.clone(), connect.clone(), &[]).await;
    let raw_token = "spy-robot-token-0123456789abcdefghijklmnopqrstuvwxyz0123456789ab";
    let creds = Arc::new(SpyCredentials {
        expected_digest: token_sha256(raw_token),
        principal: robot("rob-spy"),
        calls: AtomicUsize::new(0),
    });
    let members = Arc::new(SpyMemberships {
        memberships: project_member("p1", &[ProjectRole::Administrator]),
        calls: AtomicUsize::new(0),
    });

    let resolver = PrincipalResolver::new(
        Arc::clone(&creds) as Arc<dyn CredentialSource>,
        Arc::clone(&members) as Arc<dyn MembershipSource>,
        &AuthLimits::DEFAULT,
    );

    assert!(matches!(
        resolver.resolve(&Credentials::Anonymous).await,
        Err(ResolveError::Unauthenticated)
    ));
    assert!(matches!(
        resolver
            .resolve(&Credentials::Bearer("wrong-token".to_owned()))
            .await,
        Err(ResolveError::Unauthenticated)
    ));
    assert_eq!(members.calls.load(Ordering::SeqCst), 0);

    let resolved = resolver
        .resolve(&Credentials::Bearer(raw_token.to_owned()))
        .await
        .unwrap();
    assert_eq!(resolved.principal(), &robot("rob-spy"));
    assert_eq!(members.calls.load(Ordering::SeqCst), 1);

    let store = Store::from_pool(pool.connect_lazy_with(connect), OPTIONS).unwrap();
    let issuer = store.manage().scope_issuer().unwrap();
    let service = Service::new(
        store.manage().clone(),
        issuer,
        Arc::clone(&members) as Arc<dyn MembershipSource>,
        ManagementLimits::DEFAULT,
    );
    let ctx = resolved.into_http_context(RequestId::new(), ClientKey::LOCAL);

    let listed = service
        .run(&ctx, projects::List::default(), Mode::Apply, None)
        .await
        .unwrap();
    assert_eq!(
        listed,
        Outcome::Applied(vec![projects::Summary {
            id: "p1".parse().unwrap(),
            display_name: "P1".into(),
            organization_id: "acme".parse().unwrap(),
            content_mcp_policy: liberty_core::ContentMcpPolicy::Drafts,
        }])
    );
    assert_eq!(
        members.calls.load(Ordering::SeqCst),
        1,
        "a read uses the memberships resolved with the request"
    );
    let written = service
        .run(&ctx, FakeWrite::on("p1"), Mode::Apply, None)
        .await
        .unwrap();
    assert!(matches!(written, Outcome::Applied(_)));
    assert_eq!(
        members.calls.load(Ordering::SeqCst),
        2,
        "a change of a project reads them once more, under the project's lock"
    );
    drop(lake);
}

#[sqlx::test(migrations = false)]
async fn long_lived_mcp_session_requeries_memberships_and_obeys_disable(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = Store::from_pool(pool.connect_lazy_with(connect.clone()), OPTIONS).unwrap();
    store.migrate().await.unwrap();
    let raw = sqlx::PgPool::connect_with(connect).await.unwrap();
    sqlx::query("INSERT INTO public.organizations (organization_id, name) VALUES ('acme', 'Acme')")
        .execute(&raw)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.projects (project_id, organization_id, display_name)
         VALUES ('p1', 'acme', 'P1')",
    )
    .execute(&raw)
    .await
    .unwrap();

    let alice: liberty_core::UserId = "alice".parse().unwrap();
    let tok = "alice-mcp-session-token-0123456789abcdefghijklmnopqrstuvwxyz01234";
    let now = Timestamp::from_micros(2_000_000_000_000_000).unwrap();
    let exp = Timestamp::from_micros(4_000_000_000_000_000).unwrap();
    store
        .access()
        .users()
        .create(liberty_store::NewUser {
            id: &alice,
            email: "alice@acme.test",
            name: "Alice",
            password_hash: None,
        })
        .await
        .unwrap();
    store
        .access()
        .memberships()
        .upsert(&"p1".parse().unwrap(), &alice, "administrator")
        .await
        .unwrap();
    store
        .access()
        .sessions()
        .create(liberty_store::NewSession {
            user: &alice,
            token_sha256: &token_sha256(tok),
            expires_at: exp,
        })
        .await
        .unwrap();

    let resolver = PrincipalResolver::for_store(store.clone(), &AuthLimits::DEFAULT)
        .with_wall_clock(move || now);
    // Long-lived MCP session authenticates once and reuses `Authenticated`.
    let caller = resolver
        .authenticate(&Credentials::Bearer(tok.to_owned()))
        .await
        .unwrap();
    let issuer = store.manage().scope_issuer().unwrap();
    let service = Service::new(
        store.manage().clone(),
        issuer,
        Arc::new(liberty_manage::StoreMembershipSource::new(store.clone())),
        ManagementLimits::DEFAULT,
    );

    let ctx1 = CallContext::mcp(caller.clone(), RequestId::new(), ClientKey::LOCAL);
    assert_projects(
        &service,
        &ctx1,
        &[projects::Summary {
            id: "p1".parse().unwrap(),
            display_name: "P1".into(),
            organization_id: "acme".parse().unwrap(),
            content_mcp_policy: liberty_core::ContentMcpPolicy::Drafts,
        }],
    )
    .await;

    // Disabling the user takes effect on the very next MCP tool call!
    store.access().users().disable(&alice).await.unwrap();
    let ctx2 = CallContext::mcp(caller, RequestId::new(), ClientKey::LOCAL);
    assert_projects(&service, &ctx2, &[]).await;
}

/// A full discovery response and a walk of single-project pages must both
/// return the authorized project/owner pairs, skipping hidden siblings.
pub(super) async fn assert_projects(
    service: &Service,
    ctx: &CallContext,
    expected: &[projects::Summary],
) {
    let list = service
        .run(ctx, projects::List::default(), Mode::Apply, None)
        .await
        .unwrap();
    assert_eq!(list, Outcome::Applied(expected.to_vec()));
    let mut after = None;
    for next in expected.iter().map(Some).chain(std::iter::once(None)) {
        let page = projects::List {
            after,
            limit: Some(std::num::NonZeroU8::MIN),
        };
        let rows = service.run(ctx, page, Mode::Apply, None).await.unwrap();
        assert_eq!(rows, Outcome::Applied(next.into_iter().cloned().collect()));
        after = next.map(|row| row.id.clone());
    }
}
