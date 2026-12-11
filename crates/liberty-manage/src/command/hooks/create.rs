//! `hook.create`: a new hook in the caller's project. Its settings are
//! refused before any store call when the webhook model refuses them;
//! after authorization its URL must reach a public or allowed address. Its
//! secret and headers are sealed for its row (refused without a key file:
//! `Error::KeysUnavailable`); a live hook of the same name is
//! `Conflict::WebhookNameExists` (Sanity's 409). The secret is answered
//! once, here.

use futures_util::future::BoxFuture;
use liberty_store::{ManageCatalog, SealedChange, StoreError};
use liberty_wire::manage::hooks::HookHeaders;

use super::Create;
use super::answer::{Hook, HookWithSecret, SecretText};
use super::settings::{Checked, Proposed, described, reachable, seal_headers, seal_secret, sent};
use crate::audit::{Change, Subject};
use crate::error::{Conflict, Error, Result, ValidationError};
use crate::service::{Applied, Call, Handler, ManageTx, Validate, target_gone};

impl Create {
    fn proposed(&self) -> Proposed<'_> {
        Proposed {
            name: &self.name,
            description: self.description.as_deref(),
            dataset: &self.dataset,
            url: &self.url,
            http_method: self.http_method.as_deref(),
            api_version: &self.api_version,
            rule: &self.rule,
            include_drafts: self.include_drafts,
            include_all_versions: self.include_all_versions,
            disabled: self.disabled,
        }
    }

    fn checked(&self) -> std::result::Result<(Checked, HookHeaders), ValidationError> {
        let headers = sent(&self.headers);
        let checked = self.proposed().check(&headers, self.secret.as_deref())?;
        Ok((checked, headers))
    }
}

/// A store refusal of a taken name as Sanity's 409; of a sealing key the
/// registry refuses as a conflict that names the fix.
pub(super) fn name_taken(error: StoreError) -> Error {
    match error {
        StoreError::WebhookNameExists => Error::Conflict(Conflict::WebhookNameExists),
        StoreError::SealingKeyRefused => Error::Conflict(Conflict::SealingKeyRefused),
        other => target_gone(other),
    }
}

impl Validate for Create {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        self.checked().map(drop)
    }
}

impl Handler for Create {
    fn subject(&self) -> Subject {
        Subject::Webhook(self.id().clone())
    }

    fn plan(&self) -> Result<Change> {
        let (checked, _) = self.checked()?;
        let fields = described(self.id(), &checked, self.secret.is_some());
        Ok(Change::created(fields))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<HookWithSecret>>> {
        Box::pin(async move {
            let (checked, headers) = self.checked()?;
            reachable(call, tx, &checked.url).await?;
            let id = self.id();
            let secret = self
                .secret
                .as_deref()
                .map(|s| seal_secret(call, id, s))
                .transpose()?;
            let headers = seal_headers(call, id, &headers)?;
            let settings = checked.stored(
                SealedChange::Set(headers.as_deref()),
                SealedChange::Set(secret.as_deref()),
            );
            let row = ManageCatalog::create_webhook(
                tx.conn(),
                call.scope(),
                &self.project,
                id,
                settings,
                call.actor_id,
            )
            .await
            .map_err(name_taken)?;
            let change = Change::created(described(id, &checked, secret.is_some()));
            let hook = Hook::of(row, || call.keys())?;
            Ok(Applied {
                output: HookWithSecret {
                    hook,
                    secret: self.secret.map(SecretText::new),
                },
                change,
            })
        })
    }
}
