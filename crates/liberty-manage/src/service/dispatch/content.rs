//! Content MCP read and write dispatch: runs after `Service::admit`, enforces
//! the one Content MCP policy check (`Service::check_content_policy`), resolves
//! live direct project membership (`Authenticated::project_identity`), checks
//! grants before own-draft authorship for `document.discard` (pinning the live
//! `_rev` from the same snapshot to close TOCTOU), binds destructive
//! confirmation after a grant-checked dry run, and executes through the HTTP
//! data-plane port.
//! Human review: auth, policy ceiling, destructive confirmation.

use futures_util::future::BoxFuture;
use liberty_core::{ContentMcpPolicy, DatasetScope, DocumentId, Rev};
use liberty_store::Store;
use liberty_wire::actions::Action as WireAction;
use serde_json::Value;

use super::named::decode;
use crate::audit::{AuditEvent, AuditOutcome, Change, Subject};
use crate::catalog::{CatalogEntry, TargetLevel};
use crate::command::content::{self, ConfirmTarget, WriteGuard};
use crate::error::{Error, Missing, Result, ValidationError};
use crate::principal::{Authenticated, ProjectIdentity};
use crate::service::Validate;
use crate::service::confirm::{self, Confirm, RowIdentity};
use crate::service::context::{CallContext, Mode, Outcome};
use crate::service::pipeline::Service;
use crate::{Command, Target};

pub(crate) struct ProjectReads {
    pub(crate) selection: content::Selection,
    pub(crate) store: Store,
    pub(crate) reader: Box<dyn content::Reader>,
}

struct WriteCall<'a> {
    service: &'a Service,
    entry: &'a CatalogEntry,
    ctx: &'a CallContext,
    binding: &'a ProjectReads,
    caller: &'a Authenticated,
    mode: Mode,
    confirm: Option<&'a Confirm>,
}

/// Never hold a management connection across dataset reads. This branch
/// uses the same admission and strict decoder, checks the Content MCP ceiling,
/// and resolves a fresh direct identity instead of management standing.
pub(crate) fn content_runner<'a, C>(
    service: &'a Service,
    ctx: &'a CallContext,
    input: Value,
    _mode: Mode,
    _confirm: Option<&'a Confirm>,
) -> BoxFuture<'a, Result<Outcome<Value>>>
where
    C: Command<Output = Value> + Into<content::Read>,
{
    Box::pin(async move {
        let (binding, caller, scope, cmd) = admit_content::<C>(service, ctx, input)?;
        service
            .check_content_policy(ctx, &scope.project, ContentMcpPolicy::Read)
            .await?;
        let identity = resolve_identity(caller, &binding.store, &scope).await?;
        binding
            .reader
            .read(identity, scope, cmd.into())
            .await
            .map(Outcome::Applied)
    })
}

/// Content write dispatch: validates input, enforces the Content MCP policy
/// ceiling, runs a grant-checked dry-run preflight before authorship checks or
/// destructive confirmation, and commits through the same `Store::commit`
/// actions path as HTTP.
pub(crate) fn content_write_runner<'a, C>(
    service: &'a Service,
    ctx: &'a CallContext,
    input: Value,
    mode: Mode,
    confirm: Option<&'a Confirm>,
) -> BoxFuture<'a, Result<Outcome<Value>>>
where
    C: Command<Output = Value> + Validate + TryInto<content::Write, Error = ValidationError>,
{
    Box::pin(async move {
        let (binding, caller, scope, cmd) = admit_content::<C>(service, ctx, input)?;
        cmd.validate()?;
        let required = C::ENTRY
            .requires()
            .required_content_policy()
            .ok_or_else(|| not_offered(&C::ENTRY, ctx))?;
        service
            .check_content_policy(ctx, &scope.project, required)
            .await?;
        let write: content::Write = cmd.try_into()?;
        let identity = resolve_identity(caller, &binding.store, &scope).await?;
        let call = WriteCall {
            service,
            entry: &C::ENTRY,
            ctx,
            binding,
            caller,
            mode,
            confirm,
        };
        call.dispatch(scope, identity, write).await
    })
}

impl WriteCall<'_> {
    async fn dispatch(
        &self,
        scope: DatasetScope,
        identity: ProjectIdentity,
        write: content::Write,
    ) -> Result<Outcome<Value>> {
        let content::Write {
            action,
            subject,
            change,
            guard,
        } = write;
        match guard {
            WriteGuard::Standard => {
                let dry_run = self.mode == Mode::DryRun;
                let value = self
                    .binding
                    .reader
                    .write(identity, scope, action, dry_run, None)
                    .await?;
                Ok(if dry_run {
                    self.would_apply(subject, change)
                } else {
                    Outcome::Applied(value)
                })
            }
            WriteGuard::Destructive(target) => {
                // Preflight with `dry_run = true` first so unauthorized callers fail
                // on document grants rather than probing existence via confirmation.
                self.binding
                    .reader
                    .write(identity, scope.clone(), action.clone(), true, None)
                    .await?;
                if self.mode == Mode::DryRun {
                    return Ok(self.would_apply(subject, change));
                }
                self.confirm_and_apply(scope, action, &target).await
            }
            WriteGuard::Discard {
                target_doc,
                purge,
                confirm,
            } => {
                self.apply_discard(
                    scope,
                    identity,
                    (action, subject, change),
                    (&target_doc, purge, &confirm),
                )
                .await
            }
        }
    }

    async fn apply_discard(
        &self,
        scope: DatasetScope,
        identity: ProjectIdentity,
        (action, subject, change): (WireAction<Value, Value>, Subject, Change),
        (target_doc, purge, target): (&DocumentId, bool, &ConfirmTarget),
    ) -> Result<Outcome<Value>> {
        let author = identity.author_id().map(str::to_owned);
        // Run grant-checked `dry_run = true` BEFORE checking authorship so
        // callers without delete/update permission always fail uniformly with
        // `Forbidden` rather than distinguishing own-only vs other/missing drafts.
        self.binding
            .reader
            .write(identity, scope.clone(), action.clone(), true, None)
            .await?;
        let own_rev: Option<Rev> = match (!purge).then_some(author).flatten() {
            Some(author) => {
                self.binding
                    .store
                    .is_draft_exclusively_authored_by(&scope, target_doc, &author)
                    .await?
            }
            None => None,
        };
        if let Some(rev) = own_rev {
            if self.mode == Mode::DryRun {
                return Ok(self.would_apply(subject, change));
            }
            let fresh = resolve_identity(self.caller, &self.binding.store, &scope).await?;
            return self
                .binding
                .reader
                .write(fresh, scope, action, false, Some(rev))
                .await
                .map(Outcome::Applied);
        }
        self.service
            .check_content_policy(self.ctx, &scope.project, ContentMcpPolicy::Publish)
            .await?;
        if self.mode == Mode::DryRun {
            return Ok(self.would_apply(subject, change));
        }
        self.confirm_and_apply(scope, action, target).await
    }

    async fn confirm_and_apply(
        &self,
        scope: DatasetScope,
        action: WireAction<Value, Value>,
        target: &ConfirmTarget,
    ) -> Result<Outcome<Value>> {
        let row_identity = find_row_identity(&self.binding.store, &scope, &target.doc_ids)
            .await?
            .ok_or(Error::NotFound(target.missing))?;
        let place = Target::Dataset(scope.clone());
        confirm::confirmed(
            self.entry,
            (&target.subject, &place),
            row_identity,
            self.confirm,
        )?;
        let fresh = resolve_identity(self.caller, &self.binding.store, &scope).await?;
        self.binding
            .reader
            .write(fresh, scope, action, false, None)
            .await
            .map(Outcome::Applied)
    }

    fn would_apply(&self, subject: Subject, change: Change) -> Outcome<Value> {
        let event = AuditEvent::new(
            self.ctx,
            self.entry.name(),
            None,
            subject,
            AuditOutcome::Applied,
            Some(change),
        );
        Outcome::WouldApply(Box::new(event))
    }
}

fn not_offered(entry: &CatalogEntry, ctx: &CallContext) -> Error {
    Error::NotOffered {
        command: entry.name(),
        channel: ctx.channel(),
    }
}

fn admit_content<'a, C: Command>(
    service: &'a Service,
    ctx: &'a CallContext,
    input: Value,
) -> Result<(&'a ProjectReads, &'a Authenticated, DatasetScope, C)> {
    let refused = || not_offered(&C::ENTRY, ctx);
    let binding = service.content.as_ref().ok_or_else(refused)?;
    let caller = ctx.mcp_caller().ok_or_else(refused)?;
    let cmd: C = decode(input)?;
    let target = cmd.target();
    service.check_selection(ctx, &target)?;
    let Target::Dataset(scope) = target else {
        return Err(refused());
    };
    Ok((binding, caller, scope, cmd))
}

async fn resolve_identity(
    caller: &Authenticated,
    store: &Store,
    scope: &DatasetScope,
) -> Result<ProjectIdentity> {
    caller
        .project_identity(store, &scope.project)
        .await
        .map_err(|source| Error::ContentRead(Box::new(source)))?
        .ok_or(Error::NotFound(Missing::Target(TargetLevel::Project)))
}

async fn find_row_identity(
    store: &Store,
    scope: &DatasetScope,
    doc_ids: &[DocumentId],
) -> Result<Option<RowIdentity>> {
    for id in doc_ids {
        if let Some(micros) = store.document_created_at_micros(scope, id).await? {
            return Ok(Some(RowIdentity::created_at(micros)));
        }
    }
    Ok(None)
}
