//! A key file the tests rotate (written by `LocalKeyFile::create` and
//! `append_key`, as `liberty key` writes it), services over it, hooks
//! sealed under it and the readers the `keys` tests share.

use std::path::PathBuf;
use std::sync::Arc;

use liberty_core::{KeyId, WebhookId};
use liberty_manage::instance::{KeyList, KeyRewrap, KeyRotate, KeySummary, Rewrapped, Rotated};
use liberty_manage::secrets::LocalKeyFile;
use liberty_manage::webhook::HookProfile;
use liberty_manage::{Result, Service};
use serde_json::json;
use tempfile::TempDir;

use crate::fake::{Lake, applied, http, operator, robot};
use crate::hooks::support::{create, names};

/// The signing secret of every hook: the canary no log or audit row holds.
pub(super) const SECRET: &str = "hunter4-rotated-signing-secret";
/// The header value of every hook: a second canary.
pub(super) const TOKEN: &str = "Bearer hunter5-rotated-header-token";

/// A key file in a directory of its own.
pub(super) struct Keyring {
    path: PathBuf,
    _dir: TempDir,
}

impl Keyring {
    /// A fresh key file of one key; that key's id.
    pub(super) fn new() -> (Self, KeyId) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keys");
        let (_, id) = LocalKeyFile::create(&path).unwrap();
        (Self { path, _dir: dir }, id)
    }

    /// Appends a fresh key, the new primary; its id.
    pub(super) fn add(&self) -> KeyId {
        LocalKeyFile::append_key(&self.path).unwrap().1
    }

    /// The keys the file holds now.
    pub(super) fn keys(&self) -> Arc<LocalKeyFile> {
        Arc::new(LocalKeyFile::open(&self.path).unwrap())
    }

    pub(super) fn path(&self) -> &std::path::Path {
        &self.path
    }
}

/// A service over `lake` sealing with `keyring`'s keys as they are now
/// (each service is a process with the key file it started with).
pub(super) fn service(lake: &Lake, keyring: &Keyring) -> Service {
    lake.service()
        .with_keys(keyring.keys())
        .with_resolver(names())
}

/// `key.rotate` to `key` as the local operator.
pub(super) async fn rotate(service: &Service, key: &KeyId) -> Result<Rotated> {
    let rotate = KeyRotate {
        key_id: key.clone(),
    };
    applied(service, &operator(), rotate, None).await
}

/// One `key.rewrap` batch after `after` as the local operator.
pub(super) async fn rewrap(service: &Service, after: Option<&WebhookId>) -> Result<Rewrapped> {
    let rewrap = KeyRewrap {
        after: after.cloned(),
    };
    applied(service, &operator(), rewrap, None).await
}

/// `key.list` as the local operator.
pub(super) async fn keys(service: &Service) -> Vec<KeySummary> {
    applied(service, &operator(), KeyList {}, None)
        .await
        .unwrap()
}

/// `key`'s state and sealed values in `key.list`.
pub(super) async fn state(service: &Service, key: &KeyId) -> (&'static str, u64) {
    let keys = keys(service).await;
    let summary = keys.iter().find(|summary| summary.key_id == *key).unwrap();
    (summary.state, summary.sealed_values)
}

/// A hook of `p1` named `name` with a secret and a custom header.
pub(super) async fn hook(service: &Service, name: &str) -> Result<WebhookId> {
    let input = create(
        "p1",
        json!({"name": name, "secret": SECRET,
               "headers": [{"name": "Authorization", "value": TOKEN}]}),
    );
    let made = applied(service, &http(&robot("admin")), input, None).await?;
    Ok(made.hook.id)
}

/// Every hook's id and the keys its secret and headers are sealed with,
/// as the database reads them from the sealed headers.
pub(super) async fn sealed_with(lake: &Lake) -> Vec<(String, Option<String>, Option<String>)> {
    sqlx::query_as(
        "SELECT webhook_id, secret_key_id, headers_key_id FROM webhooks ORDER BY webhook_id",
    )
    .fetch_all(lake.pool())
    .await
    .unwrap()
}

/// Whether the delivery worker's read of hook `id` opens its secret and
/// headers with `keyring`'s keys (`HookProfile::open`).
pub(super) async fn opens(lake: &Lake, keyring: &Keyring, id: &WebhookId) -> bool {
    let hook = lake
        .store()
        .webhook_outbox()
        .hook(id)
        .await
        .unwrap()
        .unwrap();
    HookProfile::open(
        &hook,
        Some(keyring.keys().as_ref()),
        (
            crate::webhook::queries(),
            liberty_core::Limits::DEFAULT.query,
        ),
    )
    .is_ok()
}
