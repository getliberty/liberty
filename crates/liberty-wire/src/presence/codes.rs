//! Bifur heartbeat frame and close/JSON-RPC error code constants matching
//! `@sanity/bifur-client@3.0.1` `ERROR_CODES`.

/// Application-level Bifur heartbeat text frame (U+2665 BLACK HEART SUIT).
///
/// `@sanity/bifur-client` filters `"♥"` out of JSON-RPC parsing while updating
/// its `heartbeats` stream for Studio's `connectionStatusStore`.
pub const HEARTBEAT: &str = "♥";

/// WebSocket close codes recognized by `@sanity/bifur-client` `ERROR_CODES`.
pub mod close_code {
    /// Malformed connection or protocol violation (`ERROR_CODES.BAD_REQUEST`).
    pub const BAD_REQUEST: u16 = 4000;
    /// Missing, invalid, or revoked credentials (`ERROR_CODES.UNAUTHORIZED`).
    pub const UNAUTHORIZED: u16 = 4001;
    /// Target dataset or project does not exist (`ERROR_CODES.NOT_FOUND`).
    pub const NOT_FOUND: u16 = 4004;
}

/// JSON-RPC 2.0 application error codes recognized by `@sanity/bifur-client`
/// and Studio's `connectionStatusStore`.
pub mod rpc_code {
    /// Invalid JSON payload (`ERROR_CODES.PARSE_ERROR`).
    pub const PARSE_ERROR: i32 = -32700;
    /// Valid JSON that is not a JSON-RPC 2.0 request (`ERROR_CODES.INVALID_REQUEST`).
    pub const INVALID_REQUEST: i32 = -32600;
    /// Unknown RPC method (`ERROR_CODES.METHOD_NOT_FOUND`).
    pub const METHOD_NOT_FOUND: i32 = -32601;
    /// Invalid or missing parameters (`ERROR_CODES.INVALID_PARAMS`).
    pub const INVALID_PARAMS: i32 = -32602;
    /// Unknown subscription id on unsubscribe (`ERROR_CODES.SUBSCRIPTION_NOT_FOUND`).
    pub const SUBSCRIPTION_NOT_FOUND: i32 = -32602;
    /// Rate limit exceeded (JSON-RPC server error range `-32000..-32099`).
    pub const RATE_LIMITED: i32 = -32029;
    /// Rejected authorization or unauthenticated call (`ERROR_CODES.UNAUTHORIZED`).
    pub const UNAUTHORIZED: i32 = 4001;
    /// Missing project or dataset (`ERROR_CODES.NOT_FOUND`).
    pub const NOT_FOUND: i32 = 4004;
}
