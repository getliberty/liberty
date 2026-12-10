//! A webhook as the store keeps it, read back: the row each sealed column
//! belongs to ([`aad`]: one home for the hook writes and the delivery
//! worker), the sealed headers opened ([`opened_headers`]), and the
//! network allowlist as a [`NetworkPolicy`] ([`stored_policy`]).
//!
//! **Security (human review):** the sealed columns' AAD.

use ipnet::IpNet;
use liberty_core::WebhookId;
use liberty_store::{StoreError, WebhookRow};

use super::header_block::HeaderBlock;
use super::network::{NetworkError, NetworkPolicy};
use crate::catalog::Command as _;
use crate::hooks::RemoveNetwork;
use crate::secrets::{Aad, KeyProvider, SealError, Sealed};

/// The table the sealed columns are in.
const TABLE: &str = "webhooks";

/// A sealed column of the `webhooks` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case", suffix = "_sealed")]
pub(crate) enum SealedColumn {
    /// `headers_sealed`: a [`HeaderBlock`].
    Headers,
    /// `secret_sealed`: a `WebhookSecret`.
    Secret,
}

impl SealedColumn {
    fn name(self) -> &'static str {
        self.into()
    }
}

/// The row a sealed column of hook `id` belongs to.
pub(crate) fn aad(id: &WebhookId, column: SealedColumn) -> Aad {
    Aad::row(TABLE, id.as_str(), column.name())
}

/// `row`'s custom headers opened with `keys` (asked for only when it has
/// some); `None` when it has none.
pub(crate) fn opened_headers<'k, E: From<SealError>>(
    row: &WebhookRow,
    keys: impl FnOnce() -> Result<&'k dyn KeyProvider, E>,
) -> Result<Option<HeaderBlock>, E> {
    let Some(bytes) = &row.settings.headers_sealed else {
        return Ok(None);
    };
    let aad = aad(&row.id, SealedColumn::Headers);
    Ok(Some(
        Sealed::<HeaderBlock>::from_bytes(bytes)?.open(keys()?, &aad)?,
    ))
}

/// Why a sealed column could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// The instance has no key file (`LIBERTY_KEY_FILE`).
    #[error("the hook's sealed settings need the instance key file, which is not configured")]
    KeysUnavailable,
    /// The bytes did not open: another key file, or a damaged column.
    #[error(transparent)]
    Seal(#[from] SealError),
}

/// The webhook policy of the stored allowlist (CIDR text, as
/// `ManageCatalog::webhook_networks` reads it): public addresses and those
/// networks. A value that does not parse, or a catch-all (stored before
/// `hook.allow_network` refused one), is [`StoreError::InvalidStoredValue`]
/// naming the entry; a catch-all's reason names the command that takes it
/// out.
pub fn stored_policy(networks: Vec<String>) -> Result<NetworkPolicy, StoreError> {
    let invalid = |value: String, reason: String| StoreError::InvalidStoredValue {
        column: "webhook_network_allowlist.cidr",
        value,
        reason,
    };
    let networks = networks
        .into_iter()
        .map(|text| match text.parse::<IpNet>() {
            Ok(net) => Ok(net),
            Err(error) => Err(invalid(text, error.to_string())),
        })
        .collect::<Result<Vec<_>, _>>()?;
    NetworkPolicy::new(networks).map_err(|error| match error {
        NetworkError::CatchAll(net) => invalid(
            net.to_string(),
            format!(
                "{error}; take it out with `{}`",
                RemoveNetwork::ENTRY.name()
            ),
        ),
    })
}
