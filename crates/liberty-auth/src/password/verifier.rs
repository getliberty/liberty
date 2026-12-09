//! [`PasswordVerifier`]: runs Argon2id hashing and verification on Tokio's
//! blocking pool behind a bounded semaphore (`AuthLimits::verify_permits`)
//! with a precomputed dummy hash so unknown-user lookups execute the same
//! Argon2id work class and never leak account existence via timing.
//! Human review: auth.

use std::fmt;
use std::sync::Arc;

use liberty_core::AuthLimits;
use tokio::sync::{AcquireError, OwnedSemaphorePermit, Semaphore, TryAcquireError};

use super::hash::{hash_password, validate_params, verify_password};
use super::{Password, PasswordError, PasswordHash, Verified};
use crate::secret::Secret;

/// Bounded blocking-pool password hasher and verifier.
///
/// Cheap to clone (`Arc` around the semaphore and immutable dummy hash).
#[derive(Clone)]
pub struct PasswordVerifier {
    limits: AuthLimits,
    permits: Arc<Semaphore>,
    /// Precomputed hash for `limits`: verifying an unknown or passwordless
    /// user hashes against this so response timing matches a real mismatch.
    dummy_hash: Arc<PasswordHash>,
}

impl PasswordVerifier {
    /// Validates `limits` (Argon2id costs and non-zero `verify_permits`) and
    /// precomputes the dummy hash once for constant-work unknown-user checks.
    pub fn new(limits: AuthLimits) -> Result<Self, PasswordError> {
        let _params = validate_params(&limits)?;
        if limits.verify_permits == 0 {
            return Err(PasswordError::InvalidParams(
                "verify_permits must be at least 1".to_owned(),
            ));
        }
        let dummy_secret = Secret::generate();
        let dummy_pw = Password::new(dummy_secret.expose())?;
        let dummy_hash = hash_password(&dummy_pw, &limits)?;
        Ok(Self {
            limits,
            permits: Arc::new(Semaphore::new(limits.verify_permits)),
            dummy_hash: Arc::new(dummy_hash),
        })
    }

    /// The configured [`AuthLimits`].
    pub const fn limits(&self) -> &AuthLimits {
        &self.limits
    }

    /// Number of currently idle blocking-pool permits.
    pub fn available_permits(&self) -> usize {
        self.permits.available_permits()
    }

    /// Hashes `password` on Tokio's blocking pool after acquiring a permit.
    pub async fn hash(&self, password: Password) -> Result<PasswordHash, PasswordError> {
        let permit = self
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|error: AcquireError| PasswordError::TaskFailed(error.to_string()))?;
        let limits = self.limits;
        tokio::task::spawn_blocking(move || {
            let outcome = hash_password(&password, &limits);
            drop(permit);
            outcome
        })
        .await
        .map_err(|error| PasswordError::TaskFailed(error.to_string()))?
    }

    /// Verifies `password` against `hash` on Tokio's blocking pool, waiting
    /// asynchronously for one of [`AuthLimits::verify_permits`] slots without
    /// stalling the async executor.
    ///
    /// Pass `None` when the user does not exist or has no password: this runs
    /// the exact same Argon2id computation against the precomputed dummy hash
    /// and always returns `Ok(Verified::Mismatch)`.
    pub async fn verify(
        &self,
        password: Password,
        hash: Option<&PasswordHash>,
    ) -> Result<Verified, PasswordError> {
        let permit = self
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|error: AcquireError| PasswordError::TaskFailed(error.to_string()))?;
        self.run_verify(permit, password, hash).await
    }

    /// Like [`Self::verify`], but returns [`PasswordError::Busy`] immediately
    /// instead of queueing when all `verify_permits` slots are busy.
    pub async fn try_verify(
        &self,
        password: Password,
        hash: Option<&PasswordHash>,
    ) -> Result<Verified, PasswordError> {
        let permit = self
            .permits
            .clone()
            .try_acquire_owned()
            .map_err(|err| match err {
                TryAcquireError::NoPermits => PasswordError::Busy,
                TryAcquireError::Closed => {
                    PasswordError::TaskFailed("password verifier semaphore closed".to_owned())
                }
            })?;
        self.run_verify(permit, password, hash).await
    }

    async fn run_verify(
        &self,
        permit: OwnedSemaphorePermit,
        password: Password,
        hash: Option<&PasswordHash>,
    ) -> Result<Verified, PasswordError> {
        let limits = self.limits;
        let is_dummy = hash.is_none();
        let target = hash.cloned().unwrap_or_else(|| (*self.dummy_hash).clone());
        let outcome = tokio::task::spawn_blocking(move || {
            let result = verify_password(&password, &target, &limits);
            drop(permit);
            result
        })
        .await
        .map_err(|error| PasswordError::TaskFailed(error.to_string()))??;
        // Never report a match against the dummy hash.
        if is_dummy {
            Ok(Verified::Mismatch)
        } else {
            Ok(outcome)
        }
    }
}

/// Never prints the dummy password hash.
impl fmt::Debug for PasswordVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PasswordVerifier")
            .field("verify_permits", &self.limits.verify_permits)
            .field("available_permits", &self.available_permits())
            .field("dummy_hash", &liberty_core::REDACTED)
            .finish_non_exhaustive()
    }
}
