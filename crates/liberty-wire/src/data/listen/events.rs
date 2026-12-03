//! `GET /v{v}/data/listen/{dataset}` server-sent events. Each variant is one SSE `event:` name; its
//! fields are the `data:` JSON.

use liberty_core::{DocumentId, Rev, TransactionId};
use serde::{Deserialize, Serialize};

use crate::error::{BoomErrorBody, LakeErrorBody};

/// One listener event. Serialized with the SSE event name as `type`, which
/// the framer moves to the `event:` line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ListenEvent<D = serde_json::Value> {
    /// The stream is open; the client refetches its snapshots.
    Welcome(ListenerName),
    /// A resume succeeded; missed events follow.
    Welcomeback(ListenerName),
    /// A resume was impossible; the client refetches. Its body is `{}` in
    /// the client tests and `{listenerName}` in the docs (OQ-20).
    Reset(ResetPayload),
    /// A document matching the listener changed.
    Mutation(Box<MutationEvent<D>>),
    /// A fatal error.
    ChannelError(ChannelError),
    /// The server ends the stream.
    Disconnect(Disconnect),
}

/// The payload of `welcome` and `welcomeback`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenerName {
    /// An opaque name for this listener.
    pub listener_name: String,
}

/// The payload of `reset`: `{}` or `{listenerName}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetPayload {
    /// An opaque name for this listener, when sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listener_name: Option<String>,
}

/// The payload of `channelError`, in the three forms clients accept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ChannelError {
    /// `{"error": "Dataset not found", "statusCode": 404, "message": …}`.
    Boom(BoomErrorBody),
    /// `{"error": {"type", "description", …}}`. Boxed: the typed error
    /// carries every field any write error can name.
    Lake(Box<LakeErrorBody>),
    /// `{"message": …}`.
    Message {
        /// What went wrong.
        message: String,
    },
}

/// The payload of `disconnect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disconnect {
    /// Why, e.g. `error` or `forced by provider`.
    pub reason: String,
}

/// The payload of `mutation`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MutationEvent<D = serde_json::Value> {
    /// `<transactionId>#<documentId>`, equal to the SSE `id:`.
    pub event_id: String,
    /// The raw id of the changed document.
    pub document_id: DocumentId,
    /// The transaction that changed it.
    pub transaction_id: TransactionId,
    /// The user id that made the change.
    pub identity: String,
    /// The mutations as executed; absent with `includeMutations=false`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mutations: Option<Vec<serde_json::Value>>,
    /// The revision before; absent when the document did not exist.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_rev: Option<Rev>,
    /// The revision after: the transaction id.
    pub result_rev: Rev,
    /// The document after, with `includeResult=true`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<D>,
    /// The document before, with `includePreviousRevision=true`: absent
    /// (`None`), `null` when it did not exist (`Some(None)`), or the document.
    #[serde(
        default = "Option::default",
        skip_serializing_if = "Option::is_none",
        with = "::serde_with::rust::double_option"
    )]
    pub previous: Option<Option<D>>,
    /// Mendoza patches between the two, with `effectFormat=mendoza`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effects: Option<Effects>,
    /// Transaction time, ISO 8601 with microseconds.
    pub timestamp: String,
    /// How the change relates to the listener's filter.
    pub transition: Transition,
    /// The visibility actually used.
    pub visibility: ListenVisibility,
    /// Events in this transaction that match this listener.
    pub transaction_total_events: u32,
    /// This event's position among them.
    pub transaction_current_event: u32,
    /// When the server dispatched the event (documented, not read by
    /// clients).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_dispatched_at: Option<String>,
}

/// A pair of mendoza patches, kept as their JSON op-code arrays. Studio
/// applies `apply` to its copy of the previous document with `_rev`
/// stripped, so the patches are computed over documents without `_rev`;
/// they are sent with `effectFormat=mendoza` also when
/// `includeMutations=false` (the preview store has no other source).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Effects {
    /// Maps the previous document to the next.
    pub apply: serde_json::Value,
    /// Maps the next document back to the previous.
    pub revert: serde_json::Value,
}

/// How a change relates to the listener's filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Transition {
    /// It matched before and after.
    Update,
    /// It matches now and did not before.
    Appear,
    /// It matched before and does not now.
    Disappear,
}

/// When a listener event is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ListenVisibility {
    /// On commit.
    Transaction,
    /// Once the change is queryable.
    Query,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn mutation_event_matches_the_documented_shape() {
        let data = json!({
            "eventId": "tx1#drafts.post-1", "documentId": "drafts.post-1",
            "transactionId": "tx1", "identity": "p-abc123",
            "mutations": [{"patch": {"id": "drafts.post-1", "set": {"title": "Hi"}}}],
            "previousRev": "tx0", "resultRev": "tx1",
            "timestamp": "2026-12-02T10:00:00.000000Z",
            "effects": {"apply": [], "revert": []},
            "transition": "update", "visibility": "transaction",
            "transactionTotalEvents": 2, "transactionCurrentEvent": 1,
        });
        let mut tagged = data.clone();
        tagged["type"] = json!("mutation");
        let event: ListenEvent = serde_json::from_value(tagged.clone()).unwrap();
        assert!(matches!(&event, ListenEvent::Mutation(m) if m.transition == Transition::Update));
        assert_eq!(serde_json::to_value(&event).unwrap(), tagged);
    }

    #[test]
    fn welcome_carries_the_listener_name() {
        let event: ListenEvent = ListenEvent::Welcome(ListenerName {
            listener_name: "l1".into(),
        });
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            json!({"type": "welcome", "listenerName": "l1"})
        );
    }

    fn mutation(extra: &serde_json::Value) -> serde_json::Value {
        let mut event = json!({
            "type": "mutation", "eventId": "tx1#a", "documentId": "a",
            "transactionId": "tx1", "identity": "p1", "resultRev": "tx1",
            "timestamp": "2026-12-02T10:00:00.000000Z", "transition": "appear",
            "visibility": "query", "transactionTotalEvents": 1,
            "transactionCurrentEvent": 0,
        });
        if let (Some(event), Some(extra)) = (event.as_object_mut(), extra.as_object()) {
            event.extend(extra.clone());
        }
        event
    }

    fn event(wire: &serde_json::Value) -> MutationEvent {
        match serde_json::from_value::<ListenEvent>(wire.clone()).unwrap() {
            ListenEvent::Mutation(event) => *event,
            other => panic!("not a mutation: {other:?}"),
        }
    }

    #[test]
    fn previous_tells_absent_from_null() {
        let absent = mutation(&json!({}));
        let null = mutation(&json!({"previous": null}));
        let document = mutation(&json!({"previous": {"_id": "a"}}));
        assert_eq!(event(&absent).previous, None);
        assert_eq!(event(&null).previous, Some(None));
        assert_eq!(event(&document).previous, Some(Some(json!({"_id": "a"}))));
        for wire in [absent, null, document] {
            let event: ListenEvent = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(&event).unwrap(), wire);
        }
    }

    /// A preview listener (`includeMutations=false`, mendoza): effects and
    /// the transaction counters, no mutations.
    #[test]
    fn preview_events_carry_effects_without_mutations() {
        let wire = mutation(&json!({"effects": {"apply": [], "revert": []}}));
        let parsed = event(&wire);
        assert!(parsed.mutations.is_none() && parsed.effects.is_some());
        assert_eq!(parsed.transaction_id.to_string(), "tx1");
        assert_eq!(parsed.transaction_total_events, 1);
    }

    #[test]
    fn message_dispatched_at_round_trips() {
        let wire = mutation(&json!({"messageDispatchedAt": "2026-12-02T10:00:00.010Z"}));
        let event: ListenEvent = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&event).unwrap(), wire);
    }

    #[test]
    fn reset_accepts_an_empty_body_and_a_listener_name() {
        for wire in [
            json!({"type": "reset"}),
            json!({"type": "reset", "listenerName": "l1"}),
        ] {
            let event: ListenEvent = serde_json::from_value(wire.clone()).unwrap();
            assert!(matches!(event, ListenEvent::Reset(_)));
            assert_eq!(serde_json::to_value(&event).unwrap(), wire);
        }
    }

    #[test]
    fn channel_error_accepts_all_three_forms() {
        let boom = json!({"type": "channelError", "error": "Dataset not found",
            "statusCode": 404, "message": "Dataset \"x\" not found"});
        let lake = json!({"type": "channelError", "error": {"type": "queryParseError",
            "description": "unexpected token", "query": "*[", "start": 1, "end": 2}});
        let message = json!({"type": "channelError", "message": "no query"});
        let parse = |wire: &serde_json::Value| match serde_json::from_value(wire.clone()) {
            Ok(ListenEvent::<serde_json::Value>::ChannelError(error)) => error,
            other => panic!("not a channel error: {other:?}"),
        };
        assert!(matches!(parse(&boom), ChannelError::Boom(_)));
        assert!(matches!(parse(&lake), ChannelError::Lake(_)));
        assert!(matches!(parse(&message), ChannelError::Message { .. }));
        for wire in [boom, lake, message] {
            let event: ListenEvent = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(&event).unwrap(), wire);
        }
    }
}
