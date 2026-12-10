//! Console password and cookie authentication. Human review: auth.
//! No robot lookup, bearer fallback or cached grants.

use std::net::IpAddr;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use liberty_auth::{IssuedSession, LoginError, PasswordAuthenticator, PasswordSession};
use liberty_core::Timestamp;
use liberty_store::{Store, StoreError};

use super::{
    CredentialSource, Presented, Principal, PrincipalResolver, ResolveError, ResolvedCaller,
    StoreMembershipSource,
};
use crate::{CallContext, ClientKey};

struct ConsoleUsers(Store);

impl CredentialSource for ConsoleUsers {
    fn authenticate_digest<'a>(
        &'a self,
        digest: &'a [u8; 32],
        now: Timestamp,
    ) -> BoxFuture<'a, Result<Option<Presented>, StoreError>> {
        Box::pin(async move {
            let session = self
                .0
                .access()
                .sessions()
                .find_active_by_digest(digest, None, now)
                .await?;
            // Console cookies are never bound to a project.
            Ok(session.map(|active| Presented {
                console_login: Some(active.created_at),
                ..Principal::User(active.user_id).into()
            }))
        })
    }
}

/// Long-lived Console authentication state. The transport must call
/// [authorize](Self::authorize) before handing out a cookie and on every
/// protected request.
pub struct ConsoleAuth {
    store: Store,
    passwords: Arc<PasswordAuthenticator>,
    resolver: PrincipalResolver,
}

impl ConsoleAuth {
    /// Share the same password verification permits and quotas with Studio.
    pub fn new(store: Store, passwords: Arc<PasswordAuthenticator>) -> Self {
        let resolver = PrincipalResolver::new(
            Arc::new(ConsoleUsers(store.clone())),
            Arc::new(StoreMembershipSource::new(store.clone())),
            passwords.limits(),
        );
        Self {
            store,
            passwords,
            resolver,
        }
    }

    /// Issue a console cookie for an authenticated user. Resolve standing
    /// before admission and revoke the session on denial.
    pub async fn login(
        &self,
        ip: IpAddr,
        email: &str,
        password: String,
    ) -> Result<IssuedSession, LoginError> {
        self.passwords
            .login(&self.store, ip, email, password, PasswordSession::Console)
            .await
    }

    /// Prepare a new local credential after checking the invited address
    /// and rate limits. No account or grant is changed by this step.
    pub async fn admin_signup_hash(
        &self,
        ip: IpAddr,
        email: &str,
        password: String,
        code: &crate::invites::AcceptCode,
    ) -> Result<liberty_auth::PasswordHash, LoginError> {
        self.passwords
            .admin_signup_hash(&self.store, ip, email, password, &code.0)
            .await
    }

    /// Check the cookie and load current user grants once per request.
    pub async fn resolve(&self, cookie: &str) -> Result<ResolvedCaller, ResolveError> {
        let auth = self
            .resolver
            .authenticate_digest(PasswordSession::Console.digest(cookie))
            .await?;
        self.resolver.load(auth).await
    }

    /// Require membership or instance administration. Each command checks its own grants.
    /// Use for initial admission and again on each protected request.
    pub async fn authorize(
        &self,
        cookie: &str,
        client: ClientKey,
    ) -> Result<CallContext, ResolveError> {
        self.resolve(cookie).await?.into_console_context(client)
    }

    /// Revoke this console cookie. Returns false if no live row changed.
    pub async fn logout(&self, cookie: &str) -> Result<bool, StoreError> {
        self.store
            .access()
            .sessions()
            .revoke_by_digest(&PasswordSession::Console.digest(cookie))
            .await
    }
}
