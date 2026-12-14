//! Transaction-group accumulator, document header parsing, and asset descriptor
//! extraction for both baseline exports and live SSE mutation streams.
//! Reuses `liberty_import::TransactionGroupAccumulator` and
//! `validate_full_dataset_mutation` so offline rehearsal and live mirroring
//! enforce identical contiguity, cursor, previous-rev, and budget rules.

use liberty_core::{Clock as _, DocumentId, ImportLimits, Rev, Timestamp, TransactionId};
use liberty_import::{
    TransactionGroupAccumulator, VerifiedTransition, validate_full_dataset_mutation,
};
use liberty_store::{
    DocumentBody, MirrorBaselineDoc, MirrorOp, MirrorTxnInput, SystemClock, is_system_group_id,
};
use liberty_wire::MutationEvent;
use serde_json::Value;

use super::assets::{AssetDescriptor, extract_asset_descriptor};
use super::{MirrorError, redact};

/// One validated, complete transaction group ready for asset sync and atomic commit.
#[derive(Debug)]
pub(crate) struct CompletedGroup {
    pub(crate) txn_id: TransactionId,
    pub(crate) committed_at: Timestamp,
    pub(crate) last_event_id: String,
    pub(crate) ops: Vec<MirrorOp>,
    pub(crate) assets: Vec<AssetDescriptor>,
}

impl CompletedGroup {
    pub(crate) fn into_txn_input(
        self,
        assets_synced_delta: i64,
        allow_baseline_overlap: bool,
    ) -> MirrorTxnInput {
        MirrorTxnInput {
            txn_id: self.txn_id,
            committed_at: self.committed_at,
            last_event_id: self.last_event_id,
            ops: self.ops,
            assets_synced_delta,
            allow_baseline_overlap,
        }
    }
}

/// Accumulates contiguous 1-based SSE mutation events into complete transaction
/// groups, delegating contiguity and byte budgeting to
/// `liberty_import::TransactionGroupAccumulator`.
#[derive(Debug)]
pub(crate) struct TxnAccumulator {
    tracker: TransactionGroupAccumulator,
    max_doc_bytes: u64,
    committed_at: Option<Timestamp>,
    ops: Vec<MirrorOp>,
    assets: Vec<AssetDescriptor>,
}

impl TxnAccumulator {
    pub(crate) fn new(limits: ImportLimits) -> Self {
        Self {
            tracker: TransactionGroupAccumulator::new(limits.chunk_bytes),
            max_doc_bytes: limits.max_document_bytes,
            committed_at: None,
            ops: Vec::new(),
            assets: Vec::new(),
        }
    }

    pub(crate) fn has_incomplete(&self) -> bool {
        self.tracker.has_incomplete()
    }

    /// Accepts one `MutationEvent`. Returns `Ok(Some(group))` when the final
    /// event (`transactionCurrentEvent == transactionTotalEvents`) completes it.
    pub(crate) fn push(
        &mut self,
        event: &MutationEvent,
        payload_bytes: u64,
    ) -> Result<Option<CompletedGroup>, MirrorError> {
        let committed_at = event.timestamp.parse::<Timestamp>().map_err(|err| {
            redact(
                err,
                MirrorError::Protocol("invalid mutation event timestamp"),
            )
        })?;
        let completed = self
            .tracker
            .accept(event, payload_bytes)
            .map_err(MirrorError::Protocol)?;
        let (op, asset) = decode_mutation_op(event, self.max_doc_bytes)?;
        if self.committed_at.is_none() {
            self.committed_at = Some(committed_at);
        }
        if let Some(op) = op {
            self.ops.push(op);
        }
        if let Some(asset) = asset {
            self.assets.push(asset);
        }
        let Some(mut done) = completed else {
            return Ok(None);
        };
        let last_event_id = done.cursors.pop().ok_or(MirrorError::Protocol(
            "missing final eventId in transaction group",
        ))?;
        let ts = self.committed_at.take().unwrap_or(committed_at);
        Ok(Some(CompletedGroup {
            txn_id: done.transaction,
            committed_at: ts,
            last_event_id,
            ops: std::mem::take(&mut self.ops),
            assets: std::mem::take(&mut self.assets),
        }))
    }
}

/// Parses one raw NDJSON baseline document into a `MirrorBaselineDoc` (returning
/// `Ok(None)` for read-only projected `_.groups.*` documents) plus an optional
/// `AssetDescriptor` when it is an image or file asset document.
pub(crate) fn parse_baseline_doc(
    raw: String,
) -> Result<Option<(MirrorBaselineDoc, Option<AssetDescriptor>)>, MirrorError> {
    let value: Value = serde_json::from_str(&raw)
        .map_err(|err| redact(err, MirrorError::Protocol("export line is not valid JSON")))?;
    let obj = value
        .as_object()
        .ok_or(MirrorError::Protocol("export line is not a JSON object"))?;
    if obj.contains_key("error") && !obj.contains_key("_id") {
        return Err(MirrorError::Protocol(
            "source export returned terminal error object",
        ));
    }
    let meta = parse_doc_meta(obj)?;
    if is_system_group_id(&meta.id.to_string()) {
        return Ok(None);
    }
    let asset = extract_asset_descriptor(&meta.id, &meta.doc_type, obj)?;
    let body = DocumentBody::from_json(raw).map_err(|err| {
        redact(
            err,
            MirrorError::Protocol("export document body failed validation"),
        )
    })?;
    let doc = MirrorBaselineDoc {
        id: meta.id,
        doc_type: meta.doc_type,
        rev: meta.rev,
        created_at: meta.created_at,
        updated_at: meta.updated_at,
        body,
    };
    Ok(Some((doc, asset)))
}

struct DocMeta {
    id: DocumentId,
    doc_type: String,
    rev: Rev,
    created_at: Timestamp,
    updated_at: Timestamp,
}

fn parse_doc_meta(obj: &serde_json::Map<String, Value>) -> Result<DocMeta, MirrorError> {
    let id: DocumentId = req_str(obj, "_id")?
        .parse()
        .map_err(|err| redact(err, MirrorError::Protocol("invalid document _id")))?;
    let doc_type = req_str(obj, "_type")?.to_owned();
    let rev: Rev = req_str(obj, "_rev")?
        .parse()
        .map_err(|err| redact(err, MirrorError::Protocol("invalid document _rev")))?;
    let fallback = SystemClock
        .timestamp()
        .map_err(|err| redact(err, MirrorError::Protocol("system clock out of range")))?;
    let created_at = parse_opt_ts(obj.get("_createdAt"))?.unwrap_or(fallback);
    let updated_at = parse_opt_ts(obj.get("_updatedAt"))?.unwrap_or(created_at);
    Ok(DocMeta {
        id,
        doc_type,
        rev,
        created_at,
        updated_at,
    })
}

fn decode_mutation_op(
    event: &MutationEvent,
    max_doc_bytes: u64,
) -> Result<(Option<MirrorOp>, Option<AssetDescriptor>), MirrorError> {
    let transition = validate_full_dataset_mutation(event).map_err(MirrorError::Protocol)?;
    if is_system_group_id(&event.document_id.to_string()) {
        return Ok((None, None));
    }
    match transition {
        VerifiedTransition::Upsert(body) => {
            let obj = body
                .as_object()
                .ok_or(MirrorError::Protocol("mutation result is not an object"))?;
            let meta = parse_doc_meta(obj)?;
            if meta.id != event.document_id || meta.rev != event.result_rev {
                return Err(MirrorError::Protocol(
                    "mutation result identity differs from event",
                ));
            }
            let asset = extract_asset_descriptor(&meta.id, &meta.doc_type, obj)?;
            let raw = serde_json::to_string(body).map_err(|err| {
                redact(
                    err,
                    MirrorError::Protocol("failed to serialize mutation result"),
                )
            })?;
            if (raw.len() as u64) > max_doc_bytes {
                return Err(MirrorError::Protocol(
                    "mutation result exceeds max document size",
                ));
            }
            let doc_body = DocumentBody::from_json(raw).map_err(|err| {
                redact(err, MirrorError::Protocol("mutation result body invalid"))
            })?;
            Ok((
                Some(MirrorOp::Upsert {
                    id: meta.id,
                    doc_type: meta.doc_type,
                    rev: meta.rev,
                    previous_rev: event.previous_rev.clone(),
                    created_at: meta.created_at,
                    updated_at: meta.updated_at,
                    body: doc_body,
                }),
                asset,
            ))
        }
        VerifiedTransition::Delete(prev_rev) => Ok((
            Some(MirrorOp::Delete {
                id: event.document_id.clone(),
                previous_rev: prev_rev.clone(),
            }),
            None,
        )),
    }
}

fn req_str<'a>(obj: &'a serde_json::Map<String, Value>, key: &str) -> Result<&'a str, MirrorError> {
    obj.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(MirrorError::Protocol(
            "document missing required string metadata",
        ))
}

fn parse_opt_ts(val: Option<&Value>) -> Result<Option<Timestamp>, MirrorError> {
    let Some(raw) = val.and_then(Value::as_str) else {
        return Ok(None);
    };
    raw.parse::<Timestamp>()
        .map(Some)
        .map_err(|err| redact(err, MirrorError::Protocol("invalid document timestamp")))
}
