//! [`Management`]: the one management service and principal resolver the
//! server binds, shared by every management route.

use std::fmt;
use std::sync::Arc;

use liberty_core::Limits;
use liberty_manage::{PrincipalResolver, Service};
use liberty_store::Store;

use crate::state::AppStateError;

pub(crate) struct Management {
    pub(super) resolver: PrincipalResolver,
    pub(super) service: Arc<Service>,
}

impl Management {
    /// The service over `store`, without keys (hooks with a signing
    /// secret or headers are refused).
    pub(crate) fn new(store: &Store, limits: &Limits) -> Result<Self, AppStateError> {
        let service = Service::for_store(store, limits.management)
            .ok_or(AppStateError::ManagementAlreadyBound)?;
        Ok(Self::with_service(store, limits, Arc::new(service)))
    }

    /// Over `service`, which the caller built for `store` (`liberty
    /// serve` shares it with its key re-wrap worker).
    pub(crate) fn with_service(store: &Store, limits: &Limits, service: Arc<Service>) -> Self {
        Self {
            resolver: PrincipalResolver::for_store(store.clone(), &limits.auth),
            service,
        }
    }
}

impl fmt::Debug for Management {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Management").finish_non_exhaustive()
    }
}
