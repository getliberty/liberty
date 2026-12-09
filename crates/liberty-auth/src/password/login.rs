//! Password and linked identity sign-in with shared session issuance.
//! Human review: auth, project admission and bearer session issuance.
//! Throttle by IP and account before lookup. Unknown, invalid, disabled,
//! passwordless and empty submissions take the bounded dummy-hash path and
//! share one refusal. A Studio session is user-wide: signing in on a project
//! host admits any active account, member or not (owner decisions F6, so
//! Studio can show a non-member its request-access screen); the session
//! holds a role only where its user is a member. One handed to an origin a
//! project stores ([`PasswordSession::BoundStudio`]) authenticates on that
//! project only (decision `2026-12-18-session-admission-fix`).

use std::net::IpAddr;
use std::time::Duration;

use liberty_core::{AuthLimits, Clock as _, ProjectId, Timestamp, UserId};
use liberty_store::{AccessError, NewSession, Store, StoredUser, SystemClock};

use super::{Password, PasswordError, PasswordHash, PasswordVerifier, Verified};
use crate::{FailureThrottle, IssuedSession, SessionToken, ThrottleError, Throttled, token_sha256};

/// The intended audience of a password login.
#[derive(Clone, Copy, Debug)]
pub enum PasswordSession<'a> {
    /// Studio bearer, on any host: it holds a role only in the projects its
    /// user is a member of.
    Studio,
    /// Studio bearer handed to an origin this project stores (not one the
    /// operator lists): it authenticates on this project only.
    BoundStudio(&'a ProjectId),
    /// Console cookie. The transport must also authorize Console access.
    Console,
}

impl PasswordSession<'_> {
    /// Storage key for issuance, authentication and revocation.
    pub fn digest(self, token: &str) -> [u8; 32] {
        match self {
            Self::Studio | Self::BoundStudio(_) => token_sha256(token),
            Self::Console => crate::secret::console_digest(token),
        }
    }
}

/// Why building a password authenticator failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PasswordLoginError {
    /// Invalid Argon2id parameters or zero verification permits.
    #[error(transparent)]
    Password(#[from] PasswordError),
    /// Invalid failed-login quota.
    #[error(transparent)]
    Throttle(#[from] ThrottleError),
}

/// Password sign-in failure. Only refusals and retry guidance are client-facing.
#[derive(Debug, thiserror::Error)]
pub enum LoginError {
    /// Uniform refusal of a wrong password, of an unknown, disabled or
    /// passwordless account, and of a linked identity without an active
    /// linked member of the project.
    #[error("Invalid email or password")]
    InvalidCredentials,
    /// Failed-login quota exceeded.
    #[error(transparent)]
    Throttled(#[from] Throttled),
    /// Verification capacity exhausted or hash operation failed.
    #[error(transparent)]
    Password(#[from] PasswordError),
    /// Account or session store operation failed.
    #[error(transparent)]
    Access(#[from] AccessError),
    /// The configured lifetime cannot be represented by the session store.
    #[error("session expiry out of range: {0}")]
    Expiry(String),
}

/// A password check can authorize both transports. A verified identity
/// can request only a Studio session for a specific project.
enum LoginProof<'a> {
    Password(&'a UserId, PasswordSession<'a>),
    Linked(&'a crate::VerifiedIdentity, &'a ProjectId),
}

/// Share one verifier and failure budget across all password entry points.
pub struct PasswordAuthenticator {
    verifier: PasswordVerifier,
    throttle: FailureThrottle,
}

impl PasswordAuthenticator {
    /// Validate limits and precompute the dummy hash once per process.
    pub fn new(limits: AuthLimits) -> Result<Self, PasswordLoginError> {
        Ok(Self {
            verifier: PasswordVerifier::new(limits)?,
            throttle: FailureThrottle::new(&limits)?,
        })
    }

    /// The same auth limits used to bound session lookups.
    pub const fn limits(&self) -> &AuthLimits {
        self.verifier.limits()
    }

    /// Verify the password, upgrade outdated hashes and issue a fresh session.
    /// No role or permission is conferred by successful sign-in.
    pub async fn login(
        &self,
        store: &Store,
        ip: IpAddr,
        email: &str,
        password: String,
        purpose: PasswordSession<'_>,
    ) -> Result<IssuedSession, LoginError> {
        let candidate = Password::new(password);
        self.throttle.check_both(ip, email)?;
        let stored = match store.access().users().find_by_email(email.trim()).await {
            Ok(user) => user,
            Err(AccessError::InvalidEmail(_)) => None,
            Err(error) => return Err(error.into()),
        };
        let (candidate, hash) = match candidate {
            Ok(password) => (password, active_password_hash(stored.as_ref())?),
            Err(PasswordError::Empty) => {
                (Password::new("liberty-empty-password-placeholder")?, None)
            }
            Err(error) => return Err(error.into()),
        };
        let verified = self
            .verifier
            .try_verify(candidate.clone(), hash.as_ref())
            .await?;
        if let (Verified::Match | Verified::MatchNeedsRehash, Some(user), Some(_)) =
            (verified, stored, hash)
        {
            if verified == Verified::MatchNeedsRehash {
                let updated = self.verifier.hash(candidate).await?;
                store
                    .access()
                    .users()
                    .update_password_hash(&user.id, updated.as_str())
                    .await?;
            }
            return self
                .issue(store, LoginProof::Password(&user.id, purpose))
                .await;
        }
        self.throttle.record_failure_both(ip, email)?;
        Err(LoginError::InvalidCredentials)
    }

    /// Prepare a password only for an unclaimed invitation to a new account.
    /// Release the lookup transaction before hashing. The caller must spend
    /// the digest again atomically with insertion and never update an account.
    pub async fn admin_signup_hash(
        &self,
        store: &Store,
        ip: IpAddr,
        email: &str,
        password: String,
        code: &crate::InviteCode,
    ) -> Result<PasswordHash, LoginError> {
        self.throttle.check_both(ip, email)?;
        let meets_policy =
            password.chars().count() >= liberty_core::ManagementLimits::MIN_SIGNUP_PASSWORD_CHARS;
        let password = Password::new(password)?;
        let pending = {
            let mut tx = store.manage().begin().await.map_err(AccessError::from)?;
            let invitation =
                liberty_store::ManageCatalog::pending_admin_invite(&mut tx, &code.sha256())
                    .await
                    .map_err(AccessError::from)?;
            tx.commit().await.map_err(AccessError::from)?;
            invitation
        };
        if !meets_policy
            || !pending.is_some_and(|invite| {
                invite.existing_user.is_none() && invite.email.eq_ignore_ascii_case(email.trim())
            })
        {
            self.throttle.record_failure_both(ip, email)?;
            return Err(LoginError::InvalidCredentials);
        }
        Ok(self.verifier.hash(password).await?)
    }

    /// Issue a Studio bearer session for a verified external identity.
    /// The store checks the link, active account and direct membership at
    /// insertion. All admission refusals have the same outcome.
    pub async fn login_linked(
        &self,
        store: &Store,
        identity: &crate::VerifiedIdentity,
        project: &ProjectId,
    ) -> Result<IssuedSession, LoginError> {
        self.issue(store, LoginProof::Linked(identity, project))
            .await
    }

    async fn issue(
        &self,
        store: &Store,
        proof: LoginProof<'_>,
    ) -> Result<IssuedSession, LoginError> {
        let token = SessionToken::generate();
        let expires_at = expiry_timestamp(self.limits().session_ttl)?;
        let sessions = store.access().sessions();
        let session = match proof {
            LoginProof::Password(user, purpose) => {
                let session = NewSession {
                    user,
                    token_sha256: &purpose.digest(token.expose()),
                    expires_at,
                };
                match purpose {
                    PasswordSession::BoundStudio(project) => {
                        sessions.create_bound_to(session, project).await?
                    }
                    PasswordSession::Studio | PasswordSession::Console => {
                        sessions.create(session).await?
                    }
                }
            }
            LoginProof::Linked(identity, project) => sessions
                .create_linked(identity.identity(), project, &token.sha256(), expires_at)
                .await?
                .ok_or(LoginError::InvalidCredentials)?,
        };
        Ok(IssuedSession {
            session_id: session.id,
            token,
            expires_at,
        })
    }
}

fn active_password_hash(user: Option<&StoredUser>) -> Result<Option<PasswordHash>, PasswordError> {
    user.filter(|user| user.disabled_at.is_none())
        .and_then(|user| user.password_hash.as_deref())
        .map(PasswordHash::new)
        .transpose()
}

/// The wall-clock instant `ttl` from now.
fn expiry_timestamp(ttl: Duration) -> Result<Timestamp, LoginError> {
    let expiry = |reason: String| LoginError::Expiry(reason);
    let now = SystemClock
        .timestamp()
        .map_err(|error| expiry(error.to_string()))?;
    let ttl = i64::try_from(ttl.as_micros()).map_err(|error| expiry(error.to_string()))?;
    let micros = now
        .micros()
        .checked_add(ttl)
        .ok_or_else(|| expiry(format!("now + {ttl} µs overflows")))?;
    Timestamp::from_micros(micros).map_err(|error| expiry(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_digest_separates_the_same_secret_from_bearer_authentication() {
        let token = SessionToken::generate();
        assert_ne!(
            PasswordSession::Console.digest(token.expose()),
            token.sha256()
        );
    }
}
