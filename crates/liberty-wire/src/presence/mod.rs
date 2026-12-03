//! Bifur WebSocket JSON-RPC 2.0 wire shapes for Studio live presence
//! (`ws(s)://<project>.<host>/{version}/socket/{dataset}`).
//!
//! Verified against vendored `@sanity/bifur-client@3.0.1` and Sanity Studio's
//! `bifurTransport.ts`.

mod codes;
mod event;
mod rpc;

pub use codes::{HEARTBEAT, close_code, rpc_code};
pub use event::{
    DisconnectPayload, PRESENCE_SUBSCRIPTION_METHOD, PresenceEvent, StatePayload,
    encode_presence_notification,
};
pub use rpc::{
    AnnounceData, AuthorizationParams, JSONRPC_VERSION, PresenceAnnounceParams,
    PresenceDisconnectParams, PresenceRollCallParams, PresenceUnsubscribeParams, RequestId,
    RpcErrorBody, RpcErrorResponse, RpcMethod, RpcMethodError, RpcParseError, RpcRequest,
    RpcResponse,
};
