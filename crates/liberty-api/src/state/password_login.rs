//! [`PasswordLogin`]: password verification, failed-login throttling,
//! single-use `sid` exchange and the [`SessionAuthenticator`] cache handle
//! shared by the password login, `/auth/fetch`, `/auth/id` and `/auth/logout`
//! routes. Human review: auth.

use std::fmt;
use std::sync::Arc;

pub use liberty_auth::PasswordLoginError;
use liberty_auth::{
    OidcProvider, PasswordAuthenticator, SessionAuthenticator, SessionToken, SidExchange,
};
use liberty_core::AuthLimits;
use liberty_store::Store;

/// Maximum pending password-login sids held in memory per node.
const MAX_PENDING_LOGIN_SIDS: usize = 1024;

/// Password login state wired into [`AppState`](super::AppState).
pub struct PasswordLogin {
    pub(crate) oidc: Option<Box<OidcProvider>>,
    pub(crate) passwords: Arc<PasswordAuthenticator>,
    pub(crate) sids: SidExchange<SessionToken>,
    pub(crate) sessions: Arc<SessionAuthenticator<Store>>,
}

impl PasswordLogin {
    /// Builds password login state from `sessions` and `limits` (validating
    /// Argon2id costs and precomputing the constant-work dummy hash once).
    pub fn new(
        sessions: Arc<SessionAuthenticator<Store>>,
        limits: AuthLimits,
    ) -> Result<Self, PasswordLoginError> {
        let passwords = Arc::new(PasswordAuthenticator::new(limits)?);
        let sids = SidExchange::from_limits(&limits, MAX_PENDING_LOGIN_SIDS);
        Ok(Self {
            oidc: None,
            passwords,
            sids,
            sessions,
        })
    }

    /// Enable sign-in through one pinned external provider. Both methods
    /// share the same local session issuance, SID exchange and revocation.
    #[must_use]
    pub fn with_oidc(mut self, provider: OidcProvider) -> Self {
        self.oidc = Some(Box::new(provider));
        self
    }

    /// Share password verification permits and throttling across login surfaces.
    pub fn authenticator(&self) -> Arc<PasswordAuthenticator> {
        Arc::clone(&self.passwords)
    }
}

/// Never prints secrets, hashes or pending sids.
impl fmt::Debug for PasswordLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PasswordLogin").finish_non_exhaustive()
    }
}
