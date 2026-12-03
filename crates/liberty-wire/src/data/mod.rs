//! The data endpoints, one module per endpoint family; each holds its URL
//! parameters next to its body or event shapes (structure §5).
//!
//! ## Modules
//!
//! - `query`: `/data/query` parameters, request and response.
//! - `doc`: `/data/doc` parameters and response.
//! - `export`: `/data/export` parameters, cursor codec and trailing cursor line.
//! - `graphql`: GraphQL execution's URL parameters (`/graphql/{dataset}/{tag}`).
//! - `mutate`: `/data/mutate` parameters, request and response.
//! - `actions`: `/data/actions` request, actions and response (public as
//!   `liberty_wire::actions`: one type per `actionType`).
//! - `listen`: `/data/listen` parameters and server-sent events.
//! - `live`: `/data/live/events` parameters.
//! - `history`: `/data/history` transaction log lines, documents, events.
//! - `references`: `/data/references` incoming references query params and response.
//! - `param`: what every family's parameter parsing shares (also `assets`).

pub mod actions;
mod doc;
mod export;
mod graphql;
mod history;
mod listen;
mod live;
mod mutate;
pub(crate) mod param;
mod query;
mod references;

pub use doc::{AllVersionsParam, DocParams, DocResponse, OmitReason, Omitted};
pub use export::{ExportCursor, ExportCursorLine, ExportMode, ExportParamError, ExportParams};
pub use graphql::GraphqlParams;
pub use history::{
    DocumentEvent, DocumentsParams, DocumentsPoint, EventKind, EventsParams,
    HistoryDocumentsResponse, HistoryEventsResponse, PublishCause, ReleaseEvent, ReleaseEventKind,
    ReleaseEventsResponse, ScheduleState, TransactionLogEntry, TransactionsParams,
};
pub use listen::{
    ChannelError, Disconnect, Effects, ListenEvent, ListenParams, ListenVisibility, ListenerName,
    MutationEvent, ResetPayload, Transition,
};
pub use live::{LiveCursor, LiveMessage, LiveParams};
pub use mutate::{
    MutateParams, MutateRequest, MutateResponse, MutationResult, Operation, Visibility,
};
pub use param::ParamError;
pub use query::{
    CacheMode, ContentSourceMap, Explain, QueryParams, QueryRequest, QueryResponse,
    ResultSourceMapMode, SourceMapDocument, SourceMapMapping, SourceMapSource,
};
pub use references::{IncomingReference, IncomingReferencesParams, IncomingReferencesResponse};
