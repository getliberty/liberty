//! [`ConfigError`]: why `serve`'s flags cannot be turned into an API
//! state, naming the flags to change.

use liberty_api::{AppStateError, HostConfigError};
use liberty_core::{LimitViolation, LimitsError};

use super::admission::AdmissionError;
use crate::config::assets::CdnHostsError;
use crate::config::connections::ConnectionCapError;
use crate::config::cors::CorsConfigError;
use crate::config::lifetime::GraceWithoutRate;
use crate::database::QueryMemoryInvalid;

/// Why `serve`'s flags cannot be turned into an API state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConfigError {
    /// `LIBERTY_API_SUFFIXES` is invalid.
    Hosts(HostConfigError),
    /// `LIBERTY_CDN_HOSTS` or `LIBERTY_PUBLIC_CDN_URL`'s host is invalid.
    CdnHosts(CdnHostsError),
    /// The CORS flags cannot be used together or on this bind.
    Cors(CorsConfigError),
    /// The connection cap is unusable.
    Connections(ConnectionCapError),
    /// The admission caps would refuse requests no client can avoid.
    Admission(AdmissionError),
    /// A rate grace without a rate.
    GraceWithoutRate(GraceWithoutRate),
    /// `LIBERTY_DB_QUERY_MEMORY_MIB` is unusable.
    QueryMemory(QueryMemoryInvalid),
    /// The limits the flags set break rules between their fields
    /// (`liberty_core::Limits::check`), every one listed.
    Limits(LimitsError),
    /// The flags break a rule between fields of the API state (the
    /// builder's rules, `liberty_api::AppStateError`).
    State(AppStateError),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Hosts(error) => write!(f, "LIBERTY_API_SUFFIXES: {error}"),
            Self::CdnHosts(error) => error.fmt(f),
            Self::Cors(error) => error.fmt(f),
            Self::Connections(error) => error.fmt(f),
            Self::Admission(error) => error.fmt(f),
            Self::GraceWithoutRate(error) => error.fmt(f),
            Self::QueryMemory(error) => error.fmt(f),
            Self::Limits(error) => limits(f, error),
            Self::State(error) => write!(f, "{}: {error}", state_flags(error)),
        }
    }
}

impl std::error::Error for ConfigError {}

/// The flags that set the fields `error` names.
fn state_flags(error: &AppStateError) -> &'static str {
    match error {
        AppStateError::OidcCallback => "OpenID Connect and API suffixes",
        AppStateError::ManagementAlreadyBound => "management service",
        AppStateError::IdleInTransactionWithinRequest { .. } => {
            "LIBERTY_DB_IDLE_IN_TRANSACTION_TIMEOUT_MS and LIBERTY_REQUEST_TIMEOUT_MS"
        }
        AppStateError::DecodeMemory(_) | AppStateError::UploadMemory(_) => {
            "AssetLimits (no flag sets them)"
        }
    }
}

/// Every rule `error` lists, each with the flags that set its fields.
fn limits(f: &mut std::fmt::Formatter<'_>, error: &LimitsError) -> std::fmt::Result {
    let count = error.violations.len();
    let rules = if count == 1 { "rule" } else { "rules" };
    write!(f, "the limits break {count} {rules}:")?;
    for violation in &error.violations {
        write!(f, "\n  - {}: {violation}", violation_flags(violation))?;
    }
    Ok(())
}

/// The flags that set the fields `violation` names.
fn violation_flags(violation: &LimitViolation) -> &'static str {
    match violation {
        LimitViolation::UploadMemory(_) => "LIBERTY_ASSET_UPLOAD_MEMORY_BYTES",
        LimitViolation::StagingAge(_) | LimitViolation::McpRequest(_) => {
            "AssetLimits, McpLimits (no flag sets them)"
        }
        LimitViolation::WriteStallWithinHeartbeat { .. } => "LIBERTY_RESPONSE_WRITE_STALL_MS",
        LimitViolation::Http1BufferBelowMinimum { .. } => {
            "HttpLimits::http1_max_buf_bytes (no flag sets it)"
        }
        LimitViolation::NoConnectionPerPeer => "LIBERTY_MAX_CONNECTIONS_PER_PEER",
        LimitViolation::NetworkBelowPeer { .. } => {
            "LIBERTY_MAX_CONNECTIONS_PER_NETWORK and LIBERTY_MAX_CONNECTIONS_PER_PEER"
        }
        LimitViolation::NoStoreSlotRequestPerPeer => {
            "HttpLimits::max_store_slot_requests_per_peer (no flag sets it)"
        }
        LimitViolation::NoExportPerPeer => "LIBERTY_MAX_EXPORTS_PER_PEER",
        LimitViolation::ExportPerPeerAboveGlobal { .. } => {
            "LIBERTY_MAX_EXPORTS_PER_PEER and LIBERTY_MAX_CONCURRENT_EXPORTS"
        }
        LimitViolation::BodyMemoryOverAddressSpace { .. } => "LIBERTY_BODY_MEMORY_BYTES",
        LimitViolation::BodyShareBelowLargestRequest { .. }
        | LimitViolation::BodyShareAbovePool { .. } => {
            "LIBERTY_BODY_MEMORY_BYTES, LIBERTY_MAX_BODY_BYTES, \
             LIBERTY_MAX_QUERY_BODY_BYTES and LIBERTY_MAX_MUTATE_BODY_BYTES"
        }
        LimitViolation::Presence(_) => "PresenceLimits (no flag sets it)",
    }
}
