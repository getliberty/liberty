//! A `mutation` event's `data` JSON as shared chunks (W5 brief §2.3):
//! every part that does not depend on the listener is encoded at most once
//! per (transaction, document), on first need, and shared as `Bytes`
//! (bodies reuse their one JSON text); per listener only the tail
//! (`transition`, `visibility`, the two counters) is written. Key order is
//! fixed here, in one place:
//!
//! `{eventId, documentId, transactionId, identity, previousRev?, resultRev,
//! timestamp, mutations?, previous?, result?, effects?, transition,
//! visibility, transactionTotalEvents, transactionCurrentEvent}`.

use std::sync::OnceLock;

use bytes::Bytes;
use liberty_core::SYSTEM_IDENTITY;
use liberty_store::{Bodies, effects_value};
use liberty_value::Value;
use liberty_wire::Transition;
use serde::Serialize;
use smallvec::SmallVec;

use crate::event::decoded::{DecodedDoc, DecodedTxn};
use crate::event::frame::Frame;
use crate::spec::EventShape;
use liberty_store::GrantBoundary;

/// The shared parts of one document's events.
#[derive(Debug, Default)]
pub(crate) struct Fragments {
    event_id: OnceLock<Bytes>,
    header: OnceLock<Bytes>,
    mutations: OnceLock<Bytes>,
    effects: OnceLock<Bytes>,
}

/// One event: document `index` of `txn`, as a listener of `shape` sees it.
pub(crate) struct EventSpec<'a> {
    pub(crate) txn: &'a DecodedTxn,
    pub(crate) index: usize,
    pub(crate) shape: EventShape,
    pub(crate) transition: Transition,
    /// Whether this document crossed a read-grant visibility boundary.
    pub(crate) boundary: GrantBoundary,
    /// Events of the transaction this listener receives.
    pub(crate) total: usize,
    /// This event's number among them, from [`FIRST_EVENT`].
    pub(crate) current: usize,
}

/// The number of a transaction's first event (OQ-10 default: 1-based, as
/// Sanity's documentation says; the client types say 0-based).
pub(crate) const FIRST_EVENT: usize = 1;

/// The longest tail: both counters at `u64::MAX`, the longest names.
const MAX_TAIL_BYTES: usize = 160;

type Chunks = SmallVec<[Bytes; 8]>;

impl EventSpec<'_> {
    fn doc(&self) -> &DecodedDoc {
        &self.txn.docs[self.index]
    }

    /// The shared chunks this event carries, in key order (encoding any
    /// not yet encoded).
    fn shared(&self) -> Chunks {
        let (txn, doc, shape) = (self.txn, self.doc(), self.shape);
        let parts = &doc.extra;
        let bodies = doc.bodies();
        let mut chunks = Chunks::new();
        chunks.push(match self.boundary {
            GrantBoundary::DeniedToAllowed => header(txn, doc, false),
            GrantBoundary::None | GrantBoundary::AllowedToDenied => {
                parts.header.get_or_init(|| header(txn, doc, true)).clone()
            }
        });
        if shape.mutations
            && let Some(chunk) = self.mutations_chunk(doc, bodies)
        {
            chunks.push(chunk);
        }
        let needs_bodies = shape.previous || shape.result;
        if needs_bodies && bodies.is_none() {
            // The tailer and a resume fill every document whose listener
            // needs bodies before queuing it: this is a bug. The event goes
            // without them rather than claiming the document did not exist.
            tracing::error!(
                liberty.transaction.seq = txn.seq.get(),
                "a listener event's bodies were not materialized; this is a bug"
            );
        }
        debug_assert!(
            !needs_bodies || bodies.is_some(),
            "the bodies of {} were not materialized",
            doc.id_text
        );
        if shape.previous
            && let Some(bodies) = bodies
        {
            chunks.push(Bytes::from_static(b",\"previous\":"));
            chunks.push(match &bodies.before {
                Some(before) if self.boundary != GrantBoundary::DeniedToAllowed => {
                    before.json.clone()
                }
                _ => Bytes::from_static(b"null"),
            });
        }
        // OQ-21 default: a `disappear` carries no `result`.
        if shape.result
            && self.transition != Transition::Disappear
            && self.boundary != GrantBoundary::AllowedToDenied
            && let Some(after) = bodies.and_then(|bodies| bodies.after.as_ref())
        {
            chunks.push(Bytes::from_static(b",\"result\":"));
            chunks.push(after.json.clone());
        }
        if shape.effects
            && let Some(chunk) = self.effects_chunk(doc, bodies)
        {
            chunks.push(chunk);
        }
        chunks
    }

    fn mutations_chunk(&self, doc: &DecodedDoc, bodies: Option<&Bodies>) -> Option<Bytes> {
        match self.boundary {
            GrantBoundary::None => Some(
                doc.extra
                    .mutations
                    .get_or_init(|| raw("mutations", &doc.mutations))
                    .clone(),
            ),
            GrantBoundary::DeniedToAllowed => {
                let after = bodies.and_then(|b| b.after.as_ref())?;
                let mut out = Vec::with_capacity(after.json.len() + 36);
                out.extend_from_slice(b",\"mutations\":[{\"createOrReplace\":");
                out.extend_from_slice(&after.json);
                out.extend_from_slice(b"}]");
                Some(Bytes::from(out))
            }
            GrantBoundary::AllowedToDenied => {
                let mut out = Vec::with_capacity(doc.id_text.len() + 36);
                out.extend_from_slice(b",\"mutations\":[{\"delete\":{\"id\":");
                json(&mut out, &*doc.id_text);
                out.extend_from_slice(b"}}]");
                Some(Bytes::from(out))
            }
        }
    }

    fn effects_chunk(&self, doc: &DecodedDoc, bodies: Option<&Bodies>) -> Option<Bytes> {
        let effects = match self.boundary {
            GrantBoundary::None => {
                return Some(
                    doc.extra
                        .effects
                        .get_or_init(|| raw("effects", &doc.effects))
                        .clone(),
                );
            }
            GrantBoundary::DeniedToAllowed => {
                let after = bodies.and_then(|b| b.after.as_ref())?;
                effects_value(&Value::Null, &after.value)
            }
            GrantBoundary::AllowedToDenied => {
                let before = bodies.and_then(|b| b.before.as_ref())?;
                effects_value(&before.value, &Value::Null)
            }
        };
        match effects {
            Ok(effects) => {
                let mut out = Vec::with_capacity(128);
                out.extend_from_slice(b",\"effects\":");
                effects.write_json(&mut out);
                Some(Bytes::from(out))
            }
            Err(error) => {
                tracing::error!(
                    %error,
                    liberty.transaction.seq = self.txn.seq.get(),
                    "synthesizing grant-boundary effects failed"
                );
                None
            }
        }
    }

    /// The bytes of this event's `data`, the tail at its longest: what a
    /// queued event is charged.
    pub(crate) fn estimated_len(&self) -> usize {
        self.shared().iter().map(Bytes::len).sum::<usize>() + MAX_TAIL_BYTES
    }

    /// The event as a frame.
    pub(crate) fn frame(&self) -> Frame {
        let mut data = self.shared();
        data.push(self.tail());
        let doc = self.doc();
        Frame::mutation(
            event_id(self.txn, doc),
            data,
            self.txn.committed_at,
            doc.id.variant(),
        )
    }

    /// `,"transition":…,"visibility":…,"transactionTotalEvents":n,
    /// "transactionCurrentEvent":k}`: the only per-listener bytes.
    fn tail(&self) -> Bytes {
        let mut out = Vec::with_capacity(MAX_TAIL_BYTES);
        out.extend_from_slice(b",\"transition\":");
        json(&mut out, &self.transition);
        out.extend_from_slice(b",\"visibility\":");
        json(&mut out, &self.shape.visibility);
        out.extend_from_slice(
            format!(
                ",\"transactionTotalEvents\":{},\"transactionCurrentEvent\":{}}}",
                self.total, self.current
            )
            .as_bytes(),
        );
        Bytes::from(out)
    }
}

/// `<transactionId>#<documentId>`: the event's id and resume token.
fn event_id(txn: &DecodedTxn, doc: &DecodedDoc) -> Bytes {
    doc.extra
        .event_id
        .get_or_init(|| Bytes::from(event_id_text(txn, doc)))
        .clone()
}

fn event_id_text(txn: &DecodedTxn, doc: &DecodedDoc) -> String {
    format!("{}#{}", txn.txn.as_str(), doc.id_text)
}

/// `{"eventId":…,…,"timestamp":…`: the opening brace and the fields every
/// listener's event of this document shares.
fn header(txn: &DecodedTxn, doc: &DecodedDoc, include_previous_rev: bool) -> Bytes {
    let mut out = Vec::with_capacity(192);
    out.extend_from_slice(b"{\"eventId\":");
    json(&mut out, &event_id_text(txn, doc));
    out.extend_from_slice(b",\"documentId\":");
    json(&mut out, &*doc.id_text);
    out.extend_from_slice(b",\"transactionId\":");
    json(&mut out, txn.txn.as_str());
    out.extend_from_slice(b",\"identity\":");
    // A write with no author (an import) is reported as the system's.
    json(&mut out, txn.author.as_deref().unwrap_or(SYSTEM_IDENTITY));
    if include_previous_rev && let Some(previous) = doc.kind.previous_rev() {
        out.extend_from_slice(b",\"previousRev\":");
        json(&mut out, previous.as_str());
    }
    out.extend_from_slice(b",\"resultRev\":");
    json(&mut out, txn.txn.as_str());
    out.extend_from_slice(b",\"timestamp\":");
    json(&mut out, &txn.committed_at.event_text());
    Bytes::from(out)
}

/// `,"<name>":<text>` for stored JSON text.
fn raw(name: &str, text: &str) -> Bytes {
    Bytes::from(format!(",\"{name}\":{text}"))
}

/// Appends `value` as JSON (strings escaped by `serde_json`).
fn json<T: Serialize + ?Sized>(out: &mut Vec<u8>, value: &T) {
    if let Err(error) = serde_json::to_writer(out, value) {
        // Strings and unit enums always serialize into a `Vec`.
        tracing::error!(%error, "a listener event field did not serialize");
    }
}

#[cfg(test)]
mod tests {
    use liberty_core::SYSTEM_IDENTITY;
    use liberty_value::Value;
    use liberty_wire::{ListenVisibility, Transition};

    use super::{EventSpec, FIRST_EVENT};
    use crate::event::decoded::DecodedTxn;
    use crate::event::decoded::tests::authorless_create;
    use crate::spec::EventShape;
    use liberty_store::GrantBoundary;
    use liberty_store::{Bodies, Body};

    fn data(txn: &DecodedTxn, shape: EventShape) -> serde_json::Value {
        let frame = EventSpec {
            txn,
            index: 0,
            shape,
            transition: Transition::Appear,
            boundary: super::GrantBoundary::None,
            total: 1,
            current: FIRST_EVENT,
        }
        .frame();
        serde_json::from_slice(&frame.data().concat()).unwrap()
    }

    const BODIES: EventShape = EventShape {
        result: true,
        previous: true,
        mutations: false,
        effects: false,
        visibility: ListenVisibility::Query,
    };

    #[test]
    fn an_authorless_write_carries_the_system_identity() {
        let shape = EventShape {
            result: false,
            previous: false,
            ..BODIES
        };
        assert_eq!(
            data(&authorless_create(), shape)["identity"],
            SYSTEM_IDENTITY
        );
    }

    /// Bodies a listener needs but nobody materialized are a bug: never
    /// `"previous":null`, which a client would read as "did not exist".
    #[test]
    #[cfg_attr(debug_assertions, should_panic(expected = "not materialized"))]
    fn missing_bodies_are_never_sent_as_null() {
        let event = data(&authorless_create(), BODIES);
        assert!(event.get("previous").is_none(), "{event}");
        assert!(event.get("result").is_none(), "{event}");
    }

    /// Effects made for a listener that may now see the document carry its
    /// numbers as `JSON.stringify` writes them, like every stored effect.
    #[test]
    fn synthesized_effects_write_numbers_as_javascript_does() {
        let txn = authorless_create();
        let after: Value = r#"{"_id":"a","_type":"t","n":[1e-6,1e17,9007199254740994]}"#
            .parse()
            .unwrap();
        let bodies = Bodies {
            before: None,
            after: Some(Body::new(after).unwrap()),
        };
        assert!(txn.docs[0].set_bodies(bodies).is_ok());
        let shape = EventShape {
            result: false,
            previous: false,
            effects: true,
            ..BODIES
        };
        let frame = EventSpec {
            txn: &txn,
            index: 0,
            shape,
            transition: Transition::Appear,
            boundary: GrantBoundary::DeniedToAllowed,
            total: 1,
            current: FIRST_EVENT,
        }
        .frame();
        let text = String::from_utf8(frame.data().concat()).unwrap();
        assert!(
            text.contains("[0.000001,100000000000000000,9007199254740994]"),
            "{text}"
        );
    }
}
