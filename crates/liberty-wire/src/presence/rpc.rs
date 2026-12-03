//! JSON-RPC 2.0 request, method, and response wire DTOs for Bifur presence.

use serde::{Deserialize, Serialize};

/// The required JSON-RPC protocol version string.
pub const JSONRPC_VERSION: &str = "2.0";

/// JSON-RPC 2.0 request identifier (echoed verbatim in responses).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    /// String id (what `@sanity/bifur-client`'s `nanoid` generator sends).
    String(String),
    /// Numeric id.
    Number(i64),
    /// Explicit JSON `null` id.
    Null,
}

/// Raw JSON-RPC 2.0 request envelope received from a Bifur client.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RpcRequest {
    /// Must equal `"2.0"`.
    pub jsonrpc: String,
    /// Optional request id (`None` for notifications).
    #[serde(default)]
    pub id: Option<RequestId>,
    /// JSON-RPC method name.
    pub method: String,
    /// Optional method parameters (clients typically include `"apiVersion": "v1"`).
    #[serde(default)]
    pub params: Option<serde_json::Value>,
}

/// Failure while parsing raw text into an [`RpcRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpcParseError {
    /// Input was not valid JSON (`-32700`).
    ParseError(String),
    /// Input was valid JSON but not a JSON-RPC 2.0 request (`-32600`).
    InvalidRequest(String),
}

/// Failure while decoding an [`RpcRequest`]'s method and parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpcMethodError {
    /// Method is not supported by the presence socket (`-32601`).
    MethodNotFound(String),
    /// Parameters did not match the method schema (`-32602`).
    InvalidParams(String),
}

/// Decoded Bifur presence JSON-RPC method call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpcMethod {
    /// `authorization`: authenticate (or renew token on) the socket.
    Authorization(AuthorizationParams),
    /// `presence_subscribe`: subscribe to presence events on this dataset.
    PresenceSubscribe,
    /// `presence_unsubscribe`: end an active presence subscription.
    PresenceUnsubscribe(PresenceUnsubscribeParams),
    /// `presence_announce`: broadcast the caller's locations.
    PresenceAnnounce(PresenceAnnounceParams),
    /// `presence_rollcall`: ask other editors to re-announce their locations.
    PresenceRollCall(PresenceRollCallParams),
    /// `presence_disconnect`: explicitly end a presence session.
    PresenceDisconnect(PresenceDisconnectParams),
}

/// Parameters of `authorization`.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct AuthorizationParams {
    /// Authorization header value (e.g. `"Bearer <token>"`).
    pub authorization: String,
}

impl std::fmt::Debug for AuthorizationParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthorizationParams")
            .field("authorization", &liberty_core::REDACTED)
            .finish()
    }
}

/// Parameters of `presence_unsubscribe`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PresenceUnsubscribeParams {
    /// Subscription identifier returned by `presence_subscribe`.
    #[serde(rename = "subscriptionId")]
    pub subscription_id: String,
}

/// Parameters of `presence_announce`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PresenceAnnounceParams {
    /// Nested announce payload (`{ locations, sessionId }`).
    pub data: AnnounceData,
}

/// Nested `data` object of [`PresenceAnnounceParams`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AnnounceData {
    /// Presence session identifier.
    #[serde(rename = "sessionId")]
    pub session_id: String,
    /// Current Studio locations for this session.
    #[serde(default)]
    pub locations: Vec<serde_json::Value>,
}

/// Parameters of `presence_rollcall`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PresenceRollCallParams {
    /// Requesting editor's presence session identifier.
    pub session: String,
}

/// Parameters of `presence_disconnect`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PresenceDisconnectParams {
    /// Session identifier being disconnected.
    pub session: String,
}

/// JSON-RPC 2.0 success response envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RpcResponse<T> {
    /// Always `"2.0"`.
    pub jsonrpc: &'static str,
    /// Echoed client request id.
    pub id: RequestId,
    /// Method result payload.
    pub result: T,
}

impl<T> RpcResponse<T> {
    /// Builds a JSON-RPC 2.0 success response for `id`.
    pub const fn ok(id: RequestId, result: T) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION,
            id,
            result,
        }
    }
}

/// JSON-RPC 2.0 error response envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RpcErrorResponse {
    /// Always `"2.0"`.
    pub jsonrpc: &'static str,
    /// Echoed client request id (`RequestId::Null` when unparsable).
    pub id: RequestId,
    /// Structured JSON-RPC error object.
    pub error: RpcErrorBody,
}

/// Error object inside [`RpcErrorResponse`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RpcErrorBody {
    /// JSON-RPC or Bifur error code (see [`super::rpc_code`]).
    pub code: i32,
    /// Human-readable error message.
    pub message: String,
    /// Optional structured error details.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

impl RpcErrorResponse {
    /// Builds a JSON-RPC 2.0 error response for `id`.
    pub fn new(id: RequestId, code: i32, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION,
            id,
            error: RpcErrorBody {
                code,
                message: message.into(),
                data: None,
            },
        }
    }
}

impl RpcRequest {
    /// Parses `text` as a JSON-RPC 2.0 request envelope.
    pub fn parse(text: &str) -> Result<Self, RpcParseError> {
        let value: serde_json::Value =
            serde_json::from_str(text).map_err(|err| RpcParseError::ParseError(err.to_string()))?;
        if !value.is_object() {
            return Err(RpcParseError::InvalidRequest(
                "request must be a JSON object".to_owned(),
            ));
        }
        let req: Self = serde_json::from_value(value).map_err(|err| {
            RpcParseError::InvalidRequest(format!("missing or invalid JSON-RPC 2.0 fields: {err}"))
        })?;
        if req.jsonrpc != JSONRPC_VERSION {
            return Err(RpcParseError::InvalidRequest(
                "jsonrpc must be \"2.0\"".to_owned(),
            ));
        }
        if req.method.is_empty() {
            return Err(RpcParseError::InvalidRequest(
                "method must not be empty".to_owned(),
            ));
        }
        Ok(req)
    }

    /// Decodes this request's method and parameters into a typed [`RpcMethod`].
    pub fn decode_method(&self) -> Result<RpcMethod, RpcMethodError> {
        match self.method.as_str() {
            "authorization" => Ok(RpcMethod::Authorization(decode_params(
                self.params.as_ref(),
            )?)),
            "presence_subscribe" => {
                if let Some(params) = &self.params
                    && !params.is_object()
                    && !params.is_null()
                {
                    return Err(RpcMethodError::InvalidParams(
                        "params must be an object".to_owned(),
                    ));
                }
                Ok(RpcMethod::PresenceSubscribe)
            }
            "presence_unsubscribe" => {
                let params: PresenceUnsubscribeParams = decode_params(self.params.as_ref())?;
                require_non_empty("subscriptionId", &params.subscription_id)?;
                Ok(RpcMethod::PresenceUnsubscribe(params))
            }
            "presence_announce" => {
                let params: PresenceAnnounceParams = decode_params(self.params.as_ref())?;
                require_non_empty("data.sessionId", &params.data.session_id)?;
                Ok(RpcMethod::PresenceAnnounce(params))
            }
            "presence_rollcall" => {
                let params: PresenceRollCallParams = decode_params(self.params.as_ref())?;
                require_non_empty("session", &params.session)?;
                Ok(RpcMethod::PresenceRollCall(params))
            }
            "presence_disconnect" => {
                let params: PresenceDisconnectParams = decode_params(self.params.as_ref())?;
                require_non_empty("session", &params.session)?;
                Ok(RpcMethod::PresenceDisconnect(params))
            }
            other => Err(RpcMethodError::MethodNotFound(other.to_owned())),
        }
    }
}

fn decode_params<T: for<'de> Deserialize<'de>>(
    params: Option<&serde_json::Value>,
) -> Result<T, RpcMethodError> {
    let value = params.ok_or_else(|| RpcMethodError::InvalidParams("missing params".to_owned()))?;
    serde_json::from_value(value.clone())
        .map_err(|err| RpcMethodError::InvalidParams(err.to_string()))
}

fn require_non_empty(field: &str, value: &str) -> Result<(), RpcMethodError> {
    if value.is_empty() {
        return Err(RpcMethodError::InvalidParams(format!(
            "{field} must not be empty"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::presence::{HEARTBEAT, rpc_code};

    #[test]
    fn authorization_debug_redacts_secret_token() {
        let params = AuthorizationParams {
            authorization: "Bearer super-secret-token".to_owned(),
        };
        let shown = format!("{params:?}");
        assert!(!shown.contains("super-secret-token"), "{shown}");
        assert!(shown.contains("<redacted>"), "{shown}");
    }

    #[test]
    fn decodes_all_bifur_client_request_shapes() {
        let cases = [
            (
                json!({
                    "jsonrpc": "2.0",
                    "method": "authorization",
                    "params": {"authorization": "Bearer tok", "apiVersion": "v1"},
                    "id": "req-1"
                }),
                RpcMethod::Authorization(AuthorizationParams {
                    authorization: "Bearer tok".to_owned(),
                }),
            ),
            (
                json!({
                    "jsonrpc": "2.0",
                    "method": "presence_subscribe",
                    "params": {"apiVersion": "v1"},
                    "id": "req-2"
                }),
                RpcMethod::PresenceSubscribe,
            ),
            (
                json!({
                    "jsonrpc": "2.0",
                    "method": "presence_unsubscribe",
                    "params": {"subscriptionId": "sub-1", "apiVersion": "v1"},
                    "id": "req-3"
                }),
                RpcMethod::PresenceUnsubscribe(PresenceUnsubscribeParams {
                    subscription_id: "sub-1".to_owned(),
                }),
            ),
            (
                json!({
                    "jsonrpc": "2.0",
                    "method": "presence_announce",
                    "params": {
                        "data": {
                            "locations": [{"type": "document", "documentId": "doc1", "path": ["title"]}],
                            "sessionId": "s1"
                        },
                        "apiVersion": "v1"
                    },
                    "id": "req-4"
                }),
                RpcMethod::PresenceAnnounce(PresenceAnnounceParams {
                    data: AnnounceData {
                        session_id: "s1".to_owned(),
                        locations: vec![
                            json!({"type": "document", "documentId": "doc1", "path": ["title"]}),
                        ],
                    },
                }),
            ),
            (
                json!({
                    "jsonrpc": "2.0",
                    "method": "presence_rollcall",
                    "params": {"session": "s1", "apiVersion": "v1"},
                    "id": "req-5"
                }),
                RpcMethod::PresenceRollCall(PresenceRollCallParams {
                    session: "s1".to_owned(),
                }),
            ),
            (
                json!({
                    "jsonrpc": "2.0",
                    "method": "presence_disconnect",
                    "params": {"session": "s1", "apiVersion": "v1"},
                    "id": "req-6"
                }),
                RpcMethod::PresenceDisconnect(PresenceDisconnectParams {
                    session: "s1".to_owned(),
                }),
            ),
        ];

        for (raw, expected) in cases {
            let req = RpcRequest::parse(&raw.to_string()).unwrap();
            assert_eq!(req.decode_method().unwrap(), expected);
        }
    }

    #[test]
    fn rejects_invalid_json_rpc_and_unknown_methods() {
        assert!(matches!(
            RpcRequest::parse("not json"),
            Err(RpcParseError::ParseError(_))
        ));
        assert!(matches!(
            RpcRequest::parse("[]"),
            Err(RpcParseError::InvalidRequest(_))
        ));
        assert!(matches!(
            RpcRequest::parse(r#"{"jsonrpc":"1.0","method":"presence_subscribe","id":"1"}"#),
            Err(RpcParseError::InvalidRequest(_))
        ));
        let unknown =
            RpcRequest::parse(r#"{"jsonrpc":"2.0","method":"unknown_rpc","id":"1"}"#).unwrap();
        assert_eq!(
            unknown.decode_method(),
            Err(RpcMethodError::MethodNotFound("unknown_rpc".to_owned()))
        );
        let empty_sess = RpcRequest::parse(
            r#"{"jsonrpc":"2.0","method":"presence_rollcall","params":{"session":""},"id":"1"}"#,
        )
        .unwrap();
        assert!(matches!(
            empty_sess.decode_method(),
            Err(RpcMethodError::InvalidParams(_))
        ));
    }

    #[test]
    fn encodes_success_error_and_heartbeat() {
        assert_eq!(HEARTBEAT, "\u{2665}");
        let ok =
            serde_json::to_value(RpcResponse::ok(RequestId::String("id1".into()), "sub1")).unwrap();
        assert_eq!(ok, json!({"jsonrpc": "2.0", "id": "id1", "result": "sub1"}));

        let err = serde_json::to_value(RpcErrorResponse::new(
            RequestId::Number(7),
            rpc_code::UNAUTHORIZED,
            "Unauthorized",
        ))
        .unwrap();
        assert_eq!(
            err,
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "error": {"code": 4001, "message": "Unauthorized"}
            })
        );
    }
}
