//! The server-managed fields every write sets:
//! `_id` (immutable), `_rev` (the transaction id), `_createdAt` (kept;
//! settable on create) and `_updatedAt` (the transaction time, clamped past
//! the stored one; settable on create).
//!
//! Fields a document lacks are appended in the order `_id`, `_createdAt`,
//! `_updatedAt`, `_rev`: the order `@sanity/mutator` (Studio's optimistic
//! copy) appends them in. Whether the server orders them so is unverified:
//! settle with reference-oracle case `create-system-field-order`.

use std::fmt::{self, Write as _};

use liberty_core::{DocumentId, Timestamp, TransactionId};
use liberty_value::{Object, ObjectBuilder, Str, Value};

use crate::transaction::document::{InvalidDocument, Times};
use crate::transaction::source::StoredDocument;

/// Named sets of server-managed top-level fields stripped when copying or
/// rewriting a document body before stamping.
///
/// The three sets differ intentionally along two axes:
///
/// - **`_id` placement:** [`Self::ActionCopy`] leaves `_id` in the copied
///   entries so inserting the target `_id` replaces it in place (preserving key
///   order), whereas [`Self::VariantClient`] and [`Self::VariantDerived`] strip
///   `_id` so `_id` and the newly built `_system` are emitted together.
/// - **`_updatedAt` handling:** [`Self::VariantClient`] keeps a client-supplied
///   `_updatedAt` so [`crate::Document::from_client`] validates it (and honors
///   a valid timestamp on create), whereas [`Self::ActionCopy`] and
///   [`Self::VariantDerived`] copy a stored document and strip `_updatedAt` so
///   the transaction stamps the new write time (matching Studio's
///   `omit('_updatedAt')`).
///
/// Every set keeps `_createdAt` and strips `_system` and `_rev`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StripSet {
    /// Action copy of a stored document to a new `_id` (`copy_to`).
    ActionCopy,
    /// Client-supplied body for `document.variant.create` (Form A).
    VariantClient,
    /// Server-derived variant body (`Copy`, `Publish`, `Unpublish`, `Edit` seed).
    VariantDerived,
}

impl StripSet {
    /// Top-level field names omitted by this strip set.
    pub(crate) const fn fields(self) -> &'static [&'static str] {
        match self {
            Self::ActionCopy => &["_system", "_updatedAt", "_rev"],
            Self::VariantClient => &["_id", "_system", "_rev"],
            Self::VariantDerived => &["_id", "_system", "_updatedAt", "_rev"],
        }
    }
}

/// Copies every top-level entry of `object` whose key is not in `strip`,
/// preserving key order and sharing nested values in O(1) per entry.
pub(crate) fn copy_without_fields(object: &Object, strip: StripSet) -> ObjectBuilder {
    let omit = strip.fields();
    let mut built = Object::builder();
    for (key, value) in object.iter() {
        if !omit.contains(&key.as_str()) {
            built.insert(key.clone(), value.clone());
        }
    }
    built
}

/// How a write relates to the document before it.
#[derive(Clone, Copy)]
pub(crate) enum Origin<'a> {
    /// A new document: a `_createdAt` string in the body is kept; a
    /// `_updatedAt` string only if the client sent it ([`Times::Client`]);
    /// a missing one is the write's time.
    Created(Times),
    /// A change of an existing document, whose `_createdAt` was this (the
    /// mutation cannot change it).
    Updated { created_at: Option<&'a Value> },
}

/// When the transaction writes a document last written at `previous`
/// (`None`: a new one): its clock `now`, or one microsecond after
/// `previous` if that is later, so `_updatedAt` never goes back on a
/// document (write-path design H3). O(1).
pub(crate) fn write_time(now: Timestamp, previous: Option<&StoredDocument>) -> Timestamp {
    previous.map_or(now, |doc| now.after(doc.updated_at))
}

/// The values one transaction stamps, built once per transaction so each
/// write only clones them (O(1), no allocation).
pub(crate) struct Stamp {
    rev: Value,
    now: Timestamp,
    /// `now` as `_createdAt`/`_updatedAt` text.
    now_text: Value,
}

impl Stamp {
    /// `_rev` = `txn` (an allocation only for ids over 23 bytes); `now`
    /// formatted once (one allocation, the formatted text; it is stored inline).
    pub(crate) fn new(txn: &TransactionId, now: Timestamp) -> Self {
        Self {
            rev: Value::String(Str::new(txn.as_str())),
            now,
            now_text: Value::String(Str::new(&now.document_text())),
        }
    }

    /// The `_updatedAt` text of a write at `at`: the shared text of `now`
    /// (O(1)), or, for a document clamped past it, its own (one
    /// allocation, only under clock skew).
    fn text(&self, at: Timestamp) -> Value {
        if at == self.now {
            return self.now_text.clone();
        }
        Value::String(Str::new(&at.document_text()))
    }

    /// Sets the system fields of `doc`, the document `id` as written by
    /// this transaction, last written at `previous`. O(k) for k fields of
    /// a small object, O(1) for a large (indexed) one owned alone;
    /// allocates only when a field is missing (one rebuild of the object),
    /// when `_id` must be written, or when the time is clamped.
    pub(crate) fn apply(
        &self,
        doc: &mut Value,
        id: &DocumentId,
        origin: Origin<'_>,
        previous: Option<&StoredDocument>,
    ) -> Result<(), InvalidDocument> {
        let Value::Object(object) = doc else {
            return Err(InvalidDocument::NotAnObject);
        };
        let id_value = match object.get("_id").and_then(Value::as_str) {
            Some(text) if names(text, id) => None,
            _ => Some(Value::String(Str::from(id.to_string()))),
        };
        let time = self.text(write_time(self.now, previous));
        let (created_at, updated_at) = match origin {
            Origin::Created(times) => {
                let created_at = kept_string(object, "_createdAt").unwrap_or_else(|| time.clone());
                let given = match times {
                    Times::Client => kept_string(object, "_updatedAt"),
                    Times::Derived => None,
                };
                (created_at, given.unwrap_or(time))
            }
            Origin::Updated { created_at } => {
                (created_at.cloned().unwrap_or_else(|| time.clone()), time)
            }
        };
        let mut fields = [
            ("_id", id_value),
            ("_createdAt", Some(created_at)),
            ("_updatedAt", Some(updated_at)),
            ("_rev", Some(self.rev.clone())),
        ];
        set_fields(object, &mut fields);
        Ok(())
    }
}

/// The string at `key`, if there is one.
fn kept_string(object: &Object, key: &str) -> Option<Value> {
    object.get(key).filter(|v| v.as_str().is_some()).cloned()
}

/// Sets each `(key, Some(value))` of `fields` (taking the value): in place
/// where the key exists and the value differs, and with one rebuild that
/// appends every missing key in `fields` order. O(k · |fields|) for a
/// small object, O(|fields|) for an indexed one.
fn set_fields(object: &mut Object, fields: &mut [(&'static str, Option<Value>)]) {
    let mut any_missing = false;
    for (key, value) in fields.iter_mut() {
        let Some(new) = value else { continue };
        match object.get(key) {
            None => any_missing = true,
            Some(old) if same_string(old, new) => *value = None,
            Some(_) => {
                if let Some(slot) = object.get_mut(key) {
                    *slot = std::mem::take(new);
                }
                *value = None;
            }
        }
    }
    if !any_missing {
        return;
    }
    let mut builder = Object::builder();
    for (key, value) in object.iter() {
        builder.insert(key.clone(), value.clone());
    }
    for (key, value) in fields.iter_mut() {
        if let Some(value) = value.take() {
            builder.insert(*key, value);
        }
    }
    *object = builder.build();
}

fn same_string(a: &Value, b: &Value) -> bool {
    matches!((a.as_str(), b.as_str()), (Some(a), Some(b)) if a == b)
}

/// Whether `text` is the id `id`, compared as `id` formats, without
/// building its text.
fn names(text: &str, id: &DocumentId) -> bool {
    let mut rest = Remaining(Some(text));
    write!(rest, "{id}").is_ok() && rest.0 == Some("")
}

/// A writer that consumes the expected text, piece by piece; `None` once a
/// piece differs.
struct Remaining<'a>(Option<&'a str>);

impl fmt::Write for Remaining<'_> {
    fn write_str(&mut self, piece: &str) -> fmt::Result {
        self.0 = self.0.and_then(|rest| rest.strip_prefix(piece));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_compares_every_variant_without_building_text() {
        for text in ["a", "drafts.a", "versions.r1.a"] {
            let id: DocumentId = text.parse().unwrap();
            assert!(names(text, &id), "{text}");
            assert!(!names(&format!("{text}x"), &id), "{text}x");
            assert!(!names("drafts.b", &id), "{text}");
        }
    }

    #[test]
    fn strip_sets_match_documented_field_membership() {
        assert_eq!(
            StripSet::ActionCopy.fields(),
            &["_system", "_updatedAt", "_rev"]
        );
        assert_eq!(
            StripSet::VariantClient.fields(),
            &["_id", "_system", "_rev"]
        );
        assert_eq!(
            StripSet::VariantDerived.fields(),
            &["_id", "_system", "_updatedAt", "_rev"]
        );
    }

    #[test]
    fn copy_without_fields_preserves_order_and_applies_each_set() {
        let doc: Value = r#"{"_type":"t","_id":"old","_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-02T00:00:00Z","_rev":"r1","_system":{"x":1},"title":"Hi"}"#
            .parse()
            .unwrap();
        let object = doc.as_object().unwrap();

        let action = Value::Object(copy_without_fields(object, StripSet::ActionCopy).build());
        assert_eq!(
            action.to_json_string(),
            r#"{"_type":"t","_id":"old","_createdAt":"2026-01-01T00:00:00Z","title":"Hi"}"#
        );

        let client = Value::Object(copy_without_fields(object, StripSet::VariantClient).build());
        assert_eq!(
            client.to_json_string(),
            r#"{"_type":"t","_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-02T00:00:00Z","title":"Hi"}"#
        );

        let derived = Value::Object(copy_without_fields(object, StripSet::VariantDerived).build());
        assert_eq!(
            derived.to_json_string(),
            r#"{"_type":"t","_createdAt":"2026-01-01T00:00:00Z","title":"Hi"}"#
        );
    }
}
