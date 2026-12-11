//! `hook.update`: changes a hook of the caller's project. The input is
//! merged onto the stored hook and its URL's reach checked (the instance's
//! allowed networks may have changed) before the hook is locked, so a slow
//! host lookup holds no row lock; then the hook is locked
//! (`FOR NO KEY UPDATE`: the delivery workers' inserts that share its key
//! do not wait), read again, the input merged and checked as a new hook
//! would be, and the URL checked again only if the stored one changed
//! meanwhile. Headers and the secret are sealed again
//! only when the input names them; otherwise their sealed bytes stay as
//! they are.

use futures_util::future::BoxFuture;
use liberty_store::{ManageCatalog, SealedChange, WebhookRow};
use liberty_wire::manage::hooks::HookHeaders;

use super::answer::{Hook, stored_rule};
use super::create::name_taken;
use super::settings::{
    Checked, Proposed, described, reachable, seal_headers, seal_secret, sent, stored_fields,
};
use super::{Rule, Update};
use crate::audit::{Change, Fields, Subject};
use crate::error::{Error, Missing, Result, ValidationError};
use crate::service::{Applied, Call, Handler, ManageTx, Validate, target_gone};

const NO_HOOK: Error = Error::NotFound(Missing::Webhook);

/// What the merge reads from the stored hook as text.
struct StoredText {
    dataset: String,
    api_version: String,
    rule: Rule,
}

impl StoredText {
    fn of(row: &WebhookRow) -> Result<Self> {
        Ok(Self {
            dataset: row.settings.dataset.to_string(),
            api_version: row.settings.api_version.to_string(),
            rule: stored_rule(row)?,
        })
    }
}

impl Update {
    /// The input merged onto the stored hook (`row`, `text`).
    fn merged<'a>(&'a self, row: &'a WebhookRow, text: &'a StoredText) -> Proposed<'a> {
        let stored = &row.settings;
        Proposed {
            name: self.name.as_deref().unwrap_or(&stored.name),
            description: match &self.description {
                Some(description) => description.as_deref(),
                None => stored.description.as_deref(),
            },
            dataset: self.dataset.as_deref().unwrap_or(&text.dataset),
            url: self.url.as_deref().unwrap_or(&stored.url),
            http_method: Some(self.http_method.as_deref().unwrap_or(&stored.http_method)),
            api_version: self.api_version.as_deref().unwrap_or(&text.api_version),
            rule: self.rule.as_ref().unwrap_or(&text.rule),
            include_drafts: self.include_drafts.unwrap_or(stored.include_drafts),
            include_all_versions: self
                .include_all_versions
                .unwrap_or(stored.include_all_versions),
            disabled: self.disabled.unwrap_or(stored.is_disabled),
        }
    }

    /// The sealed headers and secret this input writes: `None` for a
    /// column it leaves out (kept as stored).
    fn sealed(&self, call: &Call<'_>, headers: Option<&HookHeaders>) -> Result<Sealing> {
        let headers = match headers {
            Some(headers) => Column::Set(seal_headers(call, &self.hook, headers)?),
            None => Column::Keep,
        };
        let secret = match &self.secret {
            Some(Some(text)) => Column::Set(Some(seal_secret(call, &self.hook, text)?)),
            Some(None) => Column::Set(None),
            None => Column::Keep,
        };
        Ok(Sealing { headers, secret })
    }
}

/// The sealed columns an update writes.
struct Sealing {
    headers: Column,
    secret: Column,
}

/// One sealed column of an update: kept as stored, or set (`None` clears
/// it).
enum Column {
    Keep,
    Set(Option<Vec<u8>>),
}

impl Column {
    fn change(&self) -> SealedChange<'_> {
        match self {
            Self::Keep => SealedChange::Keep,
            Self::Set(bytes) => SealedChange::Set(bytes.as_deref()),
        }
    }
}

impl Validate for Update {
    /// Validates every supplied patch field through the one webhook model
    /// ([`Proposed::check`]) before any store call, on dry runs too.
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        let placeholder_rule = Rule {
            on: vec!["create".to_owned()],
            filter: None,
            projection: None,
        };
        let headers = self
            .headers
            .as_deref()
            .map_or_else(HookHeaders::default, sent);
        let secret = self.secret.as_ref().and_then(Option::as_deref);
        let proposed = Proposed {
            name: self.name.as_deref().unwrap_or("x"),
            description: self.description.as_ref().and_then(Option::as_deref),
            dataset: self.dataset.as_deref().unwrap_or("*"),
            url: self.url.as_deref().unwrap_or("https://example.invalid"),
            http_method: self.http_method.as_deref(),
            api_version: self.api_version.as_deref().unwrap_or("v1"),
            rule: self.rule.as_ref().unwrap_or(&placeholder_rule),
            include_drafts: self.include_drafts.unwrap_or(false),
            include_all_versions: self.include_all_versions.unwrap_or(false),
            disabled: self.disabled.unwrap_or(false),
        };
        proposed.check(&headers, secret).map(drop)
    }
}

impl Handler for Update {
    fn subject(&self) -> Subject {
        Subject::Webhook(self.hook.clone())
    }

    fn plan(&self) -> Result<Change> {
        let id = Fields::new().with("id", &self.hook);
        Ok(Change::updated(id.clone(), id))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<Hook>>> {
        Box::pin(async move { self.write(call, tx).await })
    }
}

impl Update {
    async fn write(self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Applied<Hook>> {
        let scope = call.scope();
        // The host resolves before the hook is locked: a slow lookup holds
        // no row lock (module header).
        let unlocked = self.stored(call, tx).await?;
        let resolved = self.checked(&unlocked)?.0.url;
        reachable(call, tx, &resolved).await?;
        ManageCatalog::lock_webhook(tx.conn(), scope, &self.project, &self.hook)
            .await
            .map_err(target_gone)?
            .ok_or(NO_HOOK)?;
        let stored = self.stored(call, tx).await?;
        let (checked, headers) = self.checked(&stored)?;
        if checked.url != resolved {
            // Another write changed the stored URL meanwhile.
            reachable(call, tx, &checked.url).await?;
        }
        let sealing = self.sealed(call, headers.as_ref())?;
        let has_secret = match &sealing.secret {
            Column::Keep => stored.has_secret,
            Column::Set(bytes) => bytes.is_some(),
        };
        let settings = checked.stored(sealing.headers.change(), sealing.secret.change());
        let row =
            ManageCatalog::update_webhook(tx.conn(), scope, &self.project, &self.hook, settings)
                .await
                .map_err(name_taken)?
                .ok_or(NO_HOOK)?;
        Ok(Applied {
            output: Hook::of(row, || call.keys())?,
            change: Change::updated(
                stored_fields(&stored),
                described(&self.hook, &checked, has_secret),
            ),
        })
    }

    /// The live hook as stored now.
    async fn stored(&self, call: &Call<'_>, tx: &mut ManageTx) -> Result<WebhookRow> {
        ManageCatalog::webhook(tx.conn(), call.scope(), &self.project, &self.hook)
            .await
            .map_err(target_gone)?
            .ok_or(NO_HOOK)
    }

    /// The input merged onto `stored` and checked, and the headers it
    /// sends (`None`: kept as stored).
    fn checked(&self, stored: &WebhookRow) -> Result<(Checked, Option<HookHeaders>)> {
        let text = StoredText::of(stored)?;
        let headers = self.headers.as_deref().map(sent);
        let secret = self.secret.as_ref().and_then(Option::as_deref);
        let checking = headers.clone().unwrap_or_default();
        let checked = self.merged(stored, &text).check(&checking, secret)?;
        Ok((checked, headers))
    }
}
