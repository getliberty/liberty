//! Custom in-slot encoders for [`EvalInput::run_encoded`](super::EvalInput::run_encoded):
//! lets callers such as GraphQL serialize `&liberty_groq::Value` straight
//! into bounded JSON bytes inside the query slot without an intermediate
//! `serde_json::Value` tree (`graphql/result-json-roundtrip`).

use liberty_groq::EvalReport;
use liberty_store::{ScanExplain, ScanSummaries};
use serde_json::value::RawValue;

use super::port::Evaluated;
use crate::error::ApiError;

/// Custom encoding result from [`EvalInput::run_encoded`](super::EvalInput::run_encoded).
pub(crate) enum EncodeOutcome {
    Bytes(Vec<u8>),
    TooLarge,
}

/// Custom encoding failure from [`EvalInput::run_encoded`](super::EvalInput::run_encoded).
pub(crate) enum EncodeError {
    Groq(liberty_groq::Error),
    Internal(String),
}

/// Outcome of [`EvalInput::run_encoded`](super::EvalInput::run_encoded): either a held
/// response or a custom encoder's size-cap rejection with telemetry preserved.
pub(crate) enum EncodedEval {
    Held(Evaluated),
    TooLarge {
        report: EvalReport,
        scans: ScanSummaries,
    },
}

/// Default GROQ JSON serializer for `/data/query` and `evaluate`.
pub(crate) fn default_encode(
    value: &liberty_groq::Value,
    limit: u64,
    deadline: Option<&dyn liberty_groq::Deadline>,
) -> Result<EncodeOutcome, EncodeError> {
    value
        .to_json_bytes(limit, deadline)
        .map(EncodeOutcome::Bytes)
        .map_err(EncodeError::Groq)
}

/// Unwraps the result of [`EvalInput::run_encoded`](super::EvalInput::run_encoded)
/// when run with [`default_encode`].
pub(crate) fn unwrap_default_encoded(outcome: EncodedEval) -> Result<Evaluated, ApiError> {
    match outcome {
        EncodedEval::Held(evaluated) => Ok(evaluated),
        EncodedEval::TooLarge { .. } => Err(ApiError::internal(
            "default GROQ serializer reports OutputBytes, never TooLarge",
        )),
    }
}

/// JSON text the encoder wrote. Valid JSON by construction; `serde_json`
/// checks it once more (`O(n)`, no allocation), and a failure is an engine
/// bug (500), never an empty result.
pub(super) fn json_text(bytes: Vec<u8>) -> Result<String, ApiError> {
    let text = String::from_utf8(bytes)
        .map_err(|error| ApiError::internal(format!("query result is not UTF-8: {error}")))?;
    serde_json::from_str::<&RawValue>(&text)
        .map_err(|error| ApiError::internal(format!("query result is not JSON: {error}")))?;
    Ok(text)
}

/// Truncates `scans` so their combined SQL bytes fit within the remaining
/// `ResultMemory` reservation (`limit - used`), returning the retained SQL
/// byte total to charge against `ResultMemory` (SEC-1).
pub(super) fn bound_explain(scans: &mut Vec<ScanExplain>, limit: u64, used: usize) -> usize {
    let room = limit.saturating_sub(used as u64);
    let mut kept = 0usize;
    let mut total = 0usize;
    for scan in scans.iter() {
        let next = total.saturating_add(scan.sql.len());
        if (next as u64) > room {
            break;
        }
        total = next;
        kept += 1;
    }
    scans.truncate(kept);
    total
}

/// Formats structured scan plans for HTTP `explain=true` responses
/// (`-- coverage: FilteredOrdered`, `-- fallback: SqlError`).
pub(crate) fn format_explain(scans: &[ScanExplain]) -> String {
    scans
        .iter()
        .map(|scan| match scan.fallback {
            Some(fallback) => format!(
                "{}\n-- coverage: {:?}\n-- fallback: {fallback:?}",
                scan.sql, scan.coverage
            ),
            None => format!("{}\n-- coverage: {:?}", scan.sql, scan.coverage),
        })
        .collect::<Vec<_>>()
        .join("\n")
}
