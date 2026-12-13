//! [`KeyFlags`]: the key-encryption key file that seals webhook secrets
//! and header values (decisions `2026-12-04-secrets-envelope`,
//! `2026-12-18-key-registry-rewrap`), flattened into every front end that
//! seals or opens them: `serve`, `mcp`, `console` and `liberty key`.
//! [`KeyFlags::service`] is their one wiring: the management service with
//! these keys, checked against the key registry before anything is served,
//! and registered first on an install with no active key yet (decision
//! `2026-12-18-key-registry-start-up`). Human review: secrets.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context as _;
use clap::Args;
use liberty_core::{KeyId, Limits};
use liberty_manage::Service;
use liberty_manage::secrets::{KeyProvider, LocalKeyFile};
use liberty_store::Store;

use crate::database::management_service;

/// Where the key-encryption keys live.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct KeyFlags {
    /// A file of `<id> <base64 32-byte key>` lines (the last is the
    /// primary), owned by the server's user and mode 0600; `liberty key
    /// init` writes it. Unset: webhooks with a signing secret or custom
    /// headers are refused (nothing is stored in clear); unsigned hooks
    /// work.
    #[arg(long, env = "LIBERTY_KEY_FILE")]
    pub(crate) key_file: Option<PathBuf>,
}

/// A management service and the keys it seals with.
pub(crate) struct Keyed {
    /// The store's one management service.
    pub(crate) service: Service,
    /// Its keys (`None`: no key file configured).
    pub(crate) keys: Option<Arc<dyn KeyProvider>>,
}

impl KeyFlags {
    /// The keys of the configured file, read and checked once; `None`
    /// when no file is configured.
    pub(crate) fn provider(&self) -> anyhow::Result<Option<Arc<dyn KeyProvider>>> {
        let Some(path) = &self.key_file else {
            return Ok(None);
        };
        let keys = LocalKeyFile::open(path).context("LIBERTY_KEY_FILE")?;
        Ok(Some(Arc::new(keys)))
    }

    /// The management service over `store` (whose schema must be current)
    /// sealing with these keys, refused unless the key file's primary key
    /// is the instance's active key: a front end never starts with a key
    /// file the registry does not expect. While no key is active (an
    /// install that predates the registry), the key file is registered as
    /// `liberty key init` would (`Service::register_key_file`), and one
    /// info line names the keys.
    pub(crate) async fn service(&self, store: &Store, limits: &Limits) -> anyhow::Result<Keyed> {
        store
            .ensure_migrated()
            .await
            .context("check the schema with `liberty migrate`")?;
        let keys = self.provider()?;
        let service = management_service(store, limits, keys.clone())?;
        let registered = service
            .register_key_file()
            .await
            .context("LIBERTY_KEY_FILE")?;
        if let Some(registered) = registered {
            let retiring: Vec<&str> = registered.retiring.iter().map(KeyId::as_str).collect();
            tracing::info!(
                active = %registered.active,
                retiring = ?retiring,
                "registered the key file's primary key as the instance's active key; \
                 `liberty serve` re-wraps the values under the retiring keys"
            );
        }
        Ok(Keyed { service, keys })
    }
}

#[cfg(test)]
mod tests;
