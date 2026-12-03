//! Serde DTOs for the Sanity Content Lake HTTP wire protocol: query, doc,
//! mutate, listen events, history NDJSON and both error envelopes.
//!
//! The wire types handle ambiguities in the protocol
//! by accepting every documented spelling. Each DTO has a round-trip test
//! against the documented example.
//!
//! # Boundaries
//!
//! - I/O-free: no HTTP types, no framing. `liberty-api` turns these into
//!   responses, `liberty-testkit` and a future Rust client read them back.
//! - Identifiers are `liberty-core` types; documents and mutations are type
//!   parameters (default `serde_json::Value`), so `liberty-mutate` and the
//!   shared document type plug in without this crate knowing them.
//!
//! ## Modules
//!
//! - `data`: the data endpoints, one module per family (query, doc, mutate,
//!   actions, listen, live, history, export, GraphQL execution), each with its parameters and bodies;
//!   `actions` is public as a module (one type per action).
//! - `control`: control-plane shapes Studio reads at boot.
//! - `error`: the error code table and both error envelopes.
//! - `hosts`: the API host suffixes and the host-name matcher.
//! - `assets`: upload parameters and responses (owned by M4 A9).
//! - `collaboration`: Comments v2 parameters, request and response DTOs (CV).
//! - `presence`: Bifur WebSocket JSON-RPC 2.0 DTOs for Studio live presence.
//! - `manage`: management-plane requests and responses including Access API permissions.

#![warn(missing_docs)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

mod assets;
pub mod collaboration;
pub mod control;
mod data;
pub mod error;
pub mod hosts;
pub mod manage;
pub mod presence;

pub use assets::{AssetSource, MetaSelection, UploadParamError, UploadParams, UploadResponse};
pub use data::actions;
pub use data::{
    AllVersionsParam, CacheMode, ChannelError, ContentSourceMap, Disconnect, DocParams,
    DocResponse, DocumentEvent, DocumentsParams, DocumentsPoint, Effects, EventKind, EventsParams,
    Explain, ExportCursor, ExportCursorLine, ExportMode, ExportParamError, ExportParams,
    GraphqlParams, HistoryDocumentsResponse, HistoryEventsResponse, IncomingReference,
    IncomingReferencesParams, IncomingReferencesResponse, ListenEvent, ListenParams,
    ListenVisibility, ListenerName, LiveCursor, LiveMessage, LiveParams, MutateParams,
    MutateRequest, MutateResponse, MutationEvent, MutationResult, OmitReason, Omitted, Operation,
    ParamError, PublishCause, QueryParams, QueryRequest, QueryResponse, ReleaseEvent,
    ReleaseEventKind, ReleaseEventsResponse, ResetPayload, ResultSourceMapMode, ScheduleState,
    SourceMapDocument, SourceMapMapping, SourceMapSource, TransactionLogEntry, TransactionsParams,
    Transition, Visibility,
};
pub use error::{
    BoomErrorBody, ErrorValue, ErrorValueKind, LakeError, LakeErrorBody, LakeErrorItem,
};
