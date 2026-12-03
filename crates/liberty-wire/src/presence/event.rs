//! Presence event wire DTOs and zero-re-serialization notification framing.

use serde::{Deserialize, Serialize};

/// The JSON-RPC notification method pushed for presence subscriptions.
pub const PRESENCE_SUBSCRIPTION_METHOD: &str = "presence_subscription";

/// One presence event pushed inside `params.result` of a `presence_subscription`
/// notification.
///
/// Field names match `bifurTransport.ts` byte-for-byte:
/// - `state` carries `m.sessionId` and `m.locations`.
/// - `rollCall` carries top-level `session` (no `m`).
/// - `disconnect` carries `m.session`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum PresenceEvent {
    /// An editor announced their current locations.
    #[serde(rename = "state")]
    State {
        /// Server-stamped authenticated user id.
        i: String,
        /// Session id and locations payload.
        m: StatePayload,
    },
    /// A newly connected editor asked peers to re-announce their locations.
    #[serde(rename = "rollCall")]
    RollCall {
        /// Server-stamped authenticated user id.
        i: String,
        /// Requesting editor's presence session id.
        session: String,
    },
    /// An editor disconnected or explicitly ended a presence session.
    #[serde(rename = "disconnect")]
    Disconnect {
        /// Server-stamped authenticated user id.
        i: String,
        /// Disconnected session payload.
        m: DisconnectPayload,
    },
}

/// Payload (`m`) of a [`PresenceEvent::State`] notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatePayload {
    /// Presence session identifier (note `sessionId` here vs `session` on disconnect).
    #[serde(rename = "sessionId")]
    pub session_id: String,
    /// Studio presence locations (arbitrary `PresenceLocation` JSON objects).
    pub locations: Vec<serde_json::Value>,
}

/// Payload (`m`) of a [`PresenceEvent::Disconnect`] notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisconnectPayload {
    /// Presence session identifier (note `session` here vs `sessionId` on state).
    pub session: String,
}

/// Wraps a pre-serialized [`PresenceEvent`] JSON object (`event_json`) into a
/// Bifur `presence_subscription` JSON-RPC 2.0 notification for
/// `subscription_id`, without re-parsing or re-serializing the event payload.
pub fn encode_presence_notification(
    subscription_id: &str,
    event_json: &str,
) -> Result<String, serde_json::Error> {
    let quoted_sub = serde_json::to_string(subscription_id)?;
    let prefix = r#"{"jsonrpc":"2.0","method":"presence_subscription","params":{"subscription":"#;
    let mid = r#","result":"#;
    let suffix = "}}";
    let mut out = String::with_capacity(
        prefix.len() + quoted_sub.len() + mid.len() + event_json.len() + suffix.len(),
    );
    out.push_str(prefix);
    out.push_str(&quoted_sub);
    out.push_str(mid);
    out.push_str(event_json);
    out.push_str(suffix);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn state_event_matches_bifur_transport_shape() {
        let event = PresenceEvent::State {
            i: "user-1".to_owned(),
            m: StatePayload {
                session_id: "sess-abc".to_owned(),
                locations: vec![json!({
                    "type": "document",
                    "documentId": "doc-1",
                    "path": ["title"],
                    "lastActiveAt": "2026-12-19T00:00:00.000Z"
                })],
            },
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(
            value,
            json!({
                "type": "state",
                "i": "user-1",
                "m": {
                    "sessionId": "sess-abc",
                    "locations": [{
                        "type": "document",
                        "documentId": "doc-1",
                        "path": ["title"],
                        "lastActiveAt": "2026-12-19T00:00:00.000Z"
                    }]
                }
            })
        );
        let round_trip: PresenceEvent = serde_json::from_value(value).unwrap();
        assert_eq!(round_trip, event);
    }

    #[test]
    fn roll_call_event_matches_bifur_transport_shape() {
        let event = PresenceEvent::RollCall {
            i: "user-2".to_owned(),
            session: "sess-rc".to_owned(),
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(
            value,
            json!({
                "type": "rollCall",
                "i": "user-2",
                "session": "sess-rc"
            })
        );
        let round_trip: PresenceEvent = serde_json::from_value(value).unwrap();
        assert_eq!(round_trip, event);
    }

    #[test]
    fn disconnect_event_matches_bifur_transport_shape() {
        let event = PresenceEvent::Disconnect {
            i: "user-3".to_owned(),
            m: DisconnectPayload {
                session: "sess-bye".to_owned(),
            },
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(
            value,
            json!({
                "type": "disconnect",
                "i": "user-3",
                "m": { "session": "sess-bye" }
            })
        );
        let round_trip: PresenceEvent = serde_json::from_value(value).unwrap();
        assert_eq!(round_trip, event);
    }

    #[test]
    fn encode_presence_notification_wraps_pre_serialized_event() {
        let event = PresenceEvent::Disconnect {
            i: "u1".to_owned(),
            m: DisconnectPayload {
                session: "s1".to_owned(),
            },
        };
        let event_json = serde_json::to_string(&event).unwrap();
        let framed = encode_presence_notification("sub-42", &event_json).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&framed).unwrap();
        assert_eq!(
            parsed,
            json!({
                "jsonrpc": "2.0",
                "method": "presence_subscription",
                "params": {
                    "subscription": "sub-42",
                    "result": {
                        "type": "disconnect",
                        "i": "u1",
                        "m": { "session": "s1" }
                    }
                }
            })
        );
    }
}
