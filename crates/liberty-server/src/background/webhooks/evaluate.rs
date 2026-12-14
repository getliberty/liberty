//! Which hooks one committed transaction fires, and with which bodies
//! ([`fire`]): each hook's compiled rule decides each document change
//! once. Before any body is read, a document that no hook can fire on
//! (its variant: drafts and versions only for hooks that include them) is
//! dropped; before any GROQ runs, each (change, hook) pair is checked
//! against the hook's operations ([`Rule::skips`]). Rules run off the
//! async runtime (`spawn_blocking`): GROQ evaluation is synchronous. Each
//! runs under the process's query limits (as listeners' filters; the
//! limits its rule was compiled under) and its own deadline,
//! `WebhookLimits::rule_timeout`: a rule over either fails its message
//! ([`BodyError::Rule`]), never the pass. A change's bodies and its kind
//! come from the store's one change model (`liberty_store::ChangedTxn`,
//! `Materializer`), its filter test and context from `liberty-groq`'s
//! `delta` (decision `2026-12-18-one-change-model`), as listeners'; `now()`
//! reads the transaction's commit time.
//!
//! A projection that reads other documents (`->`, `*`) reads the dataset
//! as it is when the transaction is processed (raw perspective, every
//! document: a hook is a project-level grant), not as the transaction
//! left it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use liberty_core::{DatasetScope, DocumentId, Perspective, QueryLimits, WebhookLimits};
use liberty_groq::{
    Caller, Cutoff, DeltaContext, DocumentSource, MemorySource, Value as GroqValue,
};
use liberty_manage::webhook::{
    Change, DeliveryError, HookProfile, Operation, RuleError, Verdict, serialized,
};
use liberty_store::{
    Body, ChangeKind, ChangedDoc, ChangedTxn, Corruption, DatasetHandle, LogError, Materializer,
    ReadAccess, Store, StoreError,
};

/// One hook fired by one document change.
#[derive(Debug)]
pub(super) struct Fired {
    /// Index of the hook in the hooks given to [`fire`].
    pub(super) hook: usize,
    /// The changed document.
    pub(super) document: DocumentId,
    /// The change's operation.
    pub(super) operation: Operation,
    /// The body to send, or why none could be built (the message is
    /// recorded as failed).
    pub(super) payload: Result<String, BodyError>,
}

/// Why a fired hook has no body: its message is recorded as failed.
#[derive(Debug, thiserror::Error)]
pub(super) enum BodyError {
    /// The filter or projection failed on this document.
    #[error(transparent)]
    Rule(RuleError),
    /// The body is over the byte limit.
    #[error(transparent)]
    Size(#[from] DeliveryError),
    /// Serialized JSON that is not UTF-8 (a serializer bug).
    #[error("webhook body is not UTF-8: {0}")]
    Utf8(#[from] std::string::FromUtf8Error),
}

/// What [`fire`] did: the work counts of one transaction.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Work {
    /// Documents whose bodies were read.
    pub(super) documents_read: usize,
    /// Rules run (at most one filter and one projection each).
    pub(super) rules_run: usize,
}

/// Why a transaction could not be decided.
#[derive(Debug, thiserror::Error)]
pub(crate) enum FireError {
    /// Its bodies could not be read: a corrupt log or a failed read.
    #[error(transparent)]
    Log(#[from] LogError),
    /// The dataset the rules read could not be opened.
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("the webhook rule task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
    /// The read check of a side failed (never for a hook's
    /// `ReadAccess::All`, which reads no body; typed, not dropped).
    #[error("the read check of a changed document failed: {0}")]
    Visible(#[from] liberty_groq::Error),
}

/// The hooks among `hooks` (all of `ds`'s, enabled, created before
/// `txn` committed) that `txn` fires, in log order then hook order; its
/// bodies are read through `bodies` (the store's one materializer) for
/// the documents some hook can fire on, and rules run under `query`
/// limits, `now()` in them reading the transaction's commit time (as in
/// listener filters: a replay decides as the first run did).
/// O(documents × hooks) checks, plus one rule run per (change, hook) pair
/// that passes them.
pub(super) async fn fire(
    (store, ds, bodies): (&Store, &DatasetHandle, &Materializer),
    txn: &Arc<ChangedTxn>,
    hooks: &[Arc<HookProfile>],
    (limits, query): (&WebhookLimits, QueryLimits),
) -> Result<(Vec<Fired>, Work), FireError> {
    let wanted = |doc: &ChangedDoc| hooks.iter().any(|hook| any_operation(hook, &doc.id));
    if !txn.docs.iter().any(wanted) {
        return Ok((Vec::new(), Work::default()));
    }
    bodies.fill(txn, wanted).await?;
    let documents_read = txn.docs.iter().filter(|doc| doc.bodies().is_some()).count();
    let source = source(store, &ds.scope, hooks, &query).await?;
    let (txn, hooks) = (Arc::clone(txn), hooks.to_vec());
    let budget = Budget {
        max_bytes: limits.max_payload_bytes,
        // A hook is the dataset's own: no one asks (`identity()` is null).
        cx: DeltaContext {
            caller: Caller::in_dataset(&ds.scope, None),
            ..DeltaContext::new(query)
        },
        timeout: limits.rule_timeout,
    };
    let (fired, rules_run) =
        tokio::task::spawn_blocking(move || decide(&txn, &hooks, source.as_ref(), &budget))
            .await??;
    Ok((
        fired,
        Work {
            documents_read,
            rules_run,
        },
    ))
}

/// Whether `hook` fires on some operation on document `id`.
fn any_operation(hook: &HookProfile, id: &DocumentId) -> bool {
    [Operation::Create, Operation::Update, Operation::Delete]
        .into_iter()
        .any(|operation| hook.rule.skips(id, operation).is_none())
}

/// What one transaction's rule runs may use.
struct Budget {
    /// The largest body.
    max_bytes: u64,
    /// The limits of each run (no parameters; its deadline is set per run).
    cx: DeltaContext,
    /// How long each run may take.
    timeout: Duration,
}

/// The documents the rules read: the dataset when one reads documents,
/// else none (no statement).
async fn source(
    store: &Store,
    scope: &DatasetScope,
    hooks: &[Arc<HookProfile>],
    query: &QueryLimits,
) -> Result<Box<dyn DocumentSource + Send>, StoreError> {
    if !hooks.iter().any(|hook| hook.rule.reads_documents()) {
        return Ok(Box::new(MemorySource::new(Vec::new())));
    }
    let source = store
        .open_source(scope, &Perspective::Raw, query.memory, |_| ReadAccess::All)
        .await?;
    Ok(Box::new(source))
}

/// Runs the rules over the documents of `txn` whose bodies were read:
/// blocking.
fn decide(
    txn: &ChangedTxn,
    hooks: &[Arc<HookProfile>],
    source: &(dyn DocumentSource + Send),
    budget: &Budget,
) -> Result<(Vec<Fired>, usize), FireError> {
    let mut fired = Vec::new();
    let mut rules_run = 0;
    for doc in txn.docs.iter().filter(|doc| doc.bodies().is_some()) {
        let operation = operation(&doc.kind);
        let mut groq: Option<Change> = None;
        for (index, hook) in hooks.iter().enumerate() {
            if hook.rule.skips(&doc.id, operation).is_some() {
                continue;
            }
            let change = match &groq {
                Some(change) => change,
                None => groq.insert(groq_change(txn, doc)?),
            };
            rules_run += 1;
            let deadline = Cutoff::at(Instant::now() + budget.timeout);
            let cx = DeltaContext {
                deadline: Some(Arc::new(deadline)),
                ..budget.cx.clone()
            };
            let payload = match hook.rule.evaluate(&doc.id, change, source, (&cx, txn.now)) {
                Ok(Verdict::Skip(_)) => continue,
                Ok(Verdict::Deliver { body, .. }) => body_text(&body, budget.max_bytes),
                Err(error) => Err(BodyError::Rule(error)),
            };
            fired.push(Fired {
                hook: index,
                document: doc.id.clone(),
                operation,
                payload,
            });
        }
    }
    Ok((fired, rules_run))
}

/// `body` as the payload text, at most `max_bytes`.
fn body_text(body: &GroqValue, max_bytes: u64) -> Result<String, BodyError> {
    Ok(String::from_utf8(serialized(body, max_bytes)?)?)
}

/// The operation of a change of `kind`.
pub(super) const fn operation(kind: &ChangeKind) -> Operation {
    match kind {
        ChangeKind::Created => Operation::Create,
        ChangeKind::Updated(_) => Operation::Update,
        ChangeKind::Deleted(_) => Operation::Delete,
    }
}

/// The change as the rule reads it, from its materialized bodies. A body
/// missing on a side its kind needs is a log that disagrees with itself.
/// The GROQ form of one side's body.
fn groq(side: Option<&Arc<Body>>) -> Option<&GroqValue> {
    side.map(|body| &body.groq)
}

fn groq_change(txn: &ChangedTxn, change: &ChangedDoc) -> Result<Change, FireError> {
    let (before, after) = change.bodies().map_or((None, None), |bodies| {
        (groq(bodies.before.as_ref()), groq(bodies.after.as_ref()))
    });
    // A hook is the project's own configuration: it sees every side
    // (`ReadAccess::All`), through the one check listeners see theirs by.
    let sides = ReadAccess::All.visible_sides(&change.id_text, before, after)?;
    let (before, after) = sides.map_or((None, None), |sides| (sides.before, sides.after));
    Ok(match (&change.kind, before, after) {
        (ChangeKind::Created, None, Some(after)) => Change::Created {
            after: after.clone(),
        },
        (ChangeKind::Updated(_), Some(before), Some(after)) => Change::Updated {
            before: before.clone(),
            after: after.clone(),
        },
        (ChangeKind::Deleted(_), Some(before), None) => Change::Deleted {
            before: before.clone(),
        },
        (kind, ..) => {
            let reason = format!("a {kind:?} change of {} without its bodies", change.id_text);
            let corrupt = Corruption::undecodable(txn.seq, reason);
            return Err(FireError::Log(LogError::Corrupt(corrupt)));
        }
    })
}
