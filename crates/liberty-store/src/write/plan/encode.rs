//! A planned transaction as the arguments of `liberty_write.commit_txn`
//! (migration 0008): the one place a plan becomes rows. Each fact of a
//! written document (body text, shadow, `_type`, `_createdAt`) is derived
//! here from the one planned `Value`, so they agree by construction; and
//! what the database cannot hold is refused first (W4 brief §1.3.6).

use liberty_core::{DocumentType, Timestamp};
use liberty_mutate::{DocumentWrite, TxnPlan};
use liberty_value::{NulCharacter, Value};
use time::OffsetDateTime;

use crate::documents::shadow::shadow;
use crate::error::StoreError;
use crate::release::{ScheduleOp, ScheduledLockTargets};
use crate::write::plan::effects::Effects;
use crate::write::{CommitError, InvalidWrite};

/// The document arrays and payload of one `commit_txn` call, documents in
/// strictly ascending id order (byte order, `COLLATE "C"`).
#[derive(Debug, Default)]
pub(crate) struct CommitArgs {
    pub(crate) at: Option<OffsetDateTime>,
    pub(crate) ops: Vec<&'static str>,
    pub(crate) ids: Vec<String>,
    pub(crate) expected: Vec<String>,
    pub(crate) created: Vec<OffsetDateTime>,
    pub(crate) types: Vec<String>,
    pub(crate) bodies: Vec<String>,
    pub(crate) idx: Vec<String>,
    pub(crate) mutations: String,
    pub(crate) effects: String,
    pub(crate) families: FamilyGuard,
    /// Schedule table mutations applied atomically in the same Postgres
    /// transaction as `commit_txn` (empty for non-release commits).
    pub(crate) schedule_ops: Vec<ScheduleOp>,
    /// Scheduled-release lock targets to verify inside the commit transaction
    /// after acquiring Tier 2b / Tier 3 advisory locks (empty for normal
    /// create/update writes that touch no `versions.*` or published deletes).
    pub(crate) scheduled_lock_targets: ScheduledLockTargets,
}

/// The families an actions request holds alone while it commits, and
/// every member it read with its `_rev` (`p_lock_bases`, `p_family_ids`,
/// `p_family_revs` of `commit_txn`): a member added, removed or rewritten
/// since the read fails the commit (OL001) and the commit re-plans. Empty
/// for mutations.
#[derive(Debug, Default)]
pub(crate) struct FamilyGuard {
    pub(crate) bases: Vec<String>,
    pub(crate) ids: Vec<String>,
    pub(crate) revs: Vec<String>,
}

/// Why encoding stopped.
pub(crate) enum EncodeError {
    Invalid(InvalidWrite),
    Store(StoreError),
}

impl From<StoreError> for EncodeError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<EncodeError> for CommitError {
    fn from(error: EncodeError) -> Self {
        match error {
            EncodeError::Invalid(invalid) => Self::Invalid(invalid),
            EncodeError::Store(store) => Self::Store(store),
        }
    }
}

/// Encodes `plan`, which logs `mutations` (JSON text) and guards
/// `families`. O(written bytes): one serialisation, one shadow and one
/// effects pass per written document. A plan that writes nothing encodes
/// to no write ([`CommitArgs::writes_nothing`]).
pub(crate) fn encode(
    plan: &TxnPlan<'_>,
    mutations: String,
    families: FamilyGuard,
) -> Result<CommitArgs, EncodeError> {
    let mut writes: Vec<(String, DocumentWrite<'_>)> = plan
        .writes()
        .map(|write| (write.id.to_string(), write))
        .collect();
    writes.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut args = CommitArgs::default();
    let mut effects = Effects::default();
    for (id, write) in writes {
        let at = write.updated_at.to_offset_date_time();
        args.at = Some(args.at.map_or(at, |max| max.max(at)));
        effects.add(&write)?;
        push_write(&mut args, id, &write)?;
    }
    args.effects = effects.into_json();
    args.mutations = mutations;
    args.families = families;
    Ok(args)
}

impl CommitArgs {
    /// Bytes of document text the commit writes.
    pub(crate) fn written_bytes(&self) -> usize {
        self.bodies.iter().map(String::len).sum()
    }

    /// Whether the transaction changes no document (Q5: nothing is logged).
    pub(crate) fn writes_nothing(&self) -> bool {
        self.ids.is_empty()
    }
}

fn push_write(
    args: &mut CommitArgs,
    id: String,
    write: &DocumentWrite<'_>,
) -> Result<(), EncodeError> {
    // `commit_txn` reads '' as "must not exist" (a create).
    let expected = match write.before {
        Some(doc) => doc.rev.to_string(),
        None => String::new(),
    };
    let Some(after) = write.after else {
        args.ops.push("d");
        args.created.push(write.updated_at.to_offset_date_time());
        args.types.push(String::new());
        args.bodies.push(String::new());
        args.idx.push("{}".to_owned());
        args.ids.push(id);
        args.expected.push(expected);
        return Ok(());
    };
    // Planning refused every `_type` `DocumentType` does not accept
    // (`liberty_mutate`'s `check_type`, on every written body).
    let kind = after
        .get("_type")
        .and_then(Value::as_str)
        .ok_or(StoreError::Invariant(
            "a planned document has no string `_type`",
        ))?
        .parse::<DocumentType>()
        .map_err(|error| StoreError::InvalidDocument {
            id: id.clone(),
            reason: error.to_string(),
        })?;
    let body = after.to_json_string_without_nul().map_err(|NulCharacter| {
        EncodeError::Invalid(InvalidWrite::NulCharacter {
            id: write.id.clone(),
        })
    })?;
    let created = match write.before {
        Some(_) => write.updated_at,
        None => created_at(after, &id)?,
    };
    args.ops
        .push(if write.before.is_some() { "u" } else { "c" });
    args.created.push(created.to_offset_date_time());
    args.types.push(kind.into_inner());
    args.bodies.push(body);
    // `idx` comes only from `documents::shadow`, its one home: the overlay
    // reads `_system.delete` from it (S13).
    args.idx.push(shadow(after).to_json_string());
    args.ids.push(id);
    args.expected.push(expected);
    Ok(())
}

/// The `_createdAt` a create wrote (planning always sets it, RFC 3339).
fn created_at(after: &Value, id: &str) -> Result<Timestamp, StoreError> {
    after
        .get("_createdAt")
        .and_then(Value::as_str)
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| StoreError::InvalidDocument {
            id: id.to_owned(),
            reason: "a created document has no RFC 3339 `_createdAt`".to_owned(),
        })
}
