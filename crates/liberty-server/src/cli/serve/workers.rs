//! The wiring of the audit prune worker `serve` starts when its flags set a
//! retention ([`audit_prune`]); the webhook workers' wiring is in
//! `serve/webhooks.rs`.

use std::sync::Arc;

use liberty_manage::Service;

use crate::background::AuditPruneWiring;
use crate::config::ServeConfig;

/// The audit prune worker's wiring, when the flags set a retention.
pub(super) fn audit_prune(
    config: &ServeConfig,
    service: &Arc<Service>,
) -> Option<AuditPruneWiring> {
    let retention_days = config.retention.audit_retention_days?;
    let service = Arc::clone(service);
    Some(AuditPruneWiring {
        service,
        retention_days,
    })
}
