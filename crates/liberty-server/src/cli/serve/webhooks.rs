//! The webhook workers' wiring at `serve`: refused while the stored network
//! allowlist holds an entry the delivery policy refuses (a catch-all
//! stored before `hook.allow_network` refused one), with an error naming
//! the entry and the command that removes it, so the workers never start
//! to fail every pass. Human review: the SSRF guard.

use std::sync::Arc;

use anyhow::Context as _;
use liberty_api::AppState;
use liberty_manage::secrets::KeyProvider;
use liberty_manage::webhook::{SystemResolver, stored_policy};
use liberty_store::{Store, StoreError};

use crate::background::WebhookWiring;
use crate::cli::hooks::REMOVE_NETWORK;

/// The webhook workers' wiring: the instance `keys`, the system resolver,
/// the public web PKI and `state`'s compiled queries (one cache per
/// process, shared with queries and listeners) and query limits, once the
/// stored allowlist reads as a policy.
pub(super) async fn webhook_wiring(
    store: &Store,
    keys: Option<Arc<dyn KeyProvider>>,
    state: &AppState,
) -> anyhow::Result<WebhookWiring> {
    let networks = store.webhook_outbox().allowed_networks().await;
    checked_allowlist(networks.context("cannot read the webhook network allowlist")?)?;
    let tls = crate::oidc::public_tls().context("cannot build the webhook TLS client")?;
    Ok(WebhookWiring {
        keys,
        resolver: Arc::new(SystemResolver),
        tls: Arc::new(tls),
        queries: Arc::clone(state.compiled_queries()),
        query_limits: *state.query_limits(),
    })
}

/// The stored allowlist `networks`, refused as the delivery worker would
/// refuse it on every pass, naming the entry and its removal.
fn checked_allowlist(networks: Vec<String>) -> anyhow::Result<()> {
    let Err(error) = stored_policy(networks) else {
        return Ok(());
    };
    let StoreError::InvalidStoredValue { value, .. } = &error else {
        return Err(error.into());
    };
    let context = format!(
        "webhooks cannot start: the network allowlist holds {value}; remove it with \
         `{REMOVE_NETWORK} {value}`, then start again"
    );
    Err(anyhow::Error::new(error).context(context))
}

#[cfg(test)]
mod tests {
    use super::checked_allowlist;

    fn networks(list: &[&str]) -> Vec<String> {
        list.iter().map(|net| (*net).to_owned()).collect()
    }

    #[test]
    fn a_stored_catch_all_stops_serve_naming_the_entry_and_its_removal() {
        assert!(checked_allowlist(networks(&["10.0.0.0/8", "fd00::/8"])).is_ok());
        for wide in ["0.0.0.0/0", "::ffff:0.0.0.0/96"] {
            let error = checked_allowlist(networks(&["10.0.0.0/8", wide])).unwrap_err();
            let shown = format!("{error:#}");
            let removal = format!("liberty hook allow-network remove {wide}");
            assert!(shown.contains(&removal), "{shown}");
            assert!(shown.contains("every address"), "{shown}");
        }
    }
}
