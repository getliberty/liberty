//! The effects of a transaction (W4 brief §3): per written document, the
//! mendoza patch from the stored document to the written one (`apply`)
//! and back (`revert`), computed once at commit and stored in the history
//! wire shape `{"<id>":{"apply":[…],"revert":[…]},…}` (`txn_log.effects`), keyed in the order the documents are written.
//! What they are diffed over (bodies without `_rev`) is `log::effects`.

use liberty_mutate::DocumentWrite;
use liberty_value::{Object, Value};

use crate::error::StoreError;
use crate::log::effects_value;

/// The effects of the transaction's writes, built in write order.
#[derive(Default)]
pub(crate) struct Effects(Object);

impl Effects {
    /// Adds the effects of `write`. O(the edit) when `before` and `after`
    /// share structure (the plan keeps the original by O(1) clone); see
    /// `effects_value`.
    pub(crate) fn add(&mut self, write: &DocumentWrite<'_>) -> Result<(), StoreError> {
        let failed = |error| StoreError::Effects {
            id: write.id.to_string(),
            error,
        };
        let effects = match (write.before, write.after) {
            (None, None) => {
                return Err(StoreError::Invariant(
                    "a planned write neither reads nor writes its document",
                ));
            }
            (before, after) => effects_value(
                before.map_or(&Value::Null, |before| &before.body),
                after.unwrap_or(&Value::Null),
            ),
        }
        .map_err(failed)?;
        self.0.insert(write.id.to_string(), effects);
        Ok(())
    }

    /// The stored text: compact JSON (`Value::write_json`, no newline).
    pub(crate) fn into_json(self) -> String {
        Value::Object(self.0).to_json_string()
    }
}

#[cfg(test)]
mod tests {
    use liberty_core::{Rev, Timestamp};
    use liberty_mendoza::{Patch, apply_patch};
    use liberty_mutate::{DocumentWrite, StoredDocument};
    use liberty_value::Value;

    use super::Effects;
    use crate::log::bodies::effects::without_rev;

    fn json(text: &str) -> Value {
        text.parse().unwrap()
    }

    /// Applies the stored `apply` to `before` and `revert` to `after`.
    fn round_trip(before: Option<&Value>, after: Option<&Value>) {
        let id = "a".parse().unwrap();
        let stored = before.map(|body| StoredDocument {
            rev: "r1".parse::<Rev>().unwrap(),
            updated_at: Timestamp::from_micros(0).unwrap(),
            body: body.clone(),
        });
        let write = DocumentWrite {
            id: &id,
            before: stored.as_ref(),
            after,
            updated_at: Timestamp::from_micros(1).unwrap(),
        };
        let mut effects = Effects::default();
        effects.add(&write).unwrap();
        let stored = json(&effects.into_json());
        let pair = stored.get("a").unwrap();
        let patch = |name| Patch::from_value(pair.get(name).unwrap()).unwrap();
        let null = Value::Null;
        let (before, after) = (before.unwrap_or(&null), after.unwrap_or(&null));
        let text = |value: &Value| value.to_json_string();
        assert_eq!(
            text(&apply_patch(before, &patch("apply")).unwrap()),
            text(after)
        );
        assert_eq!(
            text(&apply_patch(after, &patch("revert")).unwrap()),
            text(before)
        );
    }

    /// Studio (`@sanity/mutator` `applyToHead`, the history `Aligner`,
    /// `applyMendozaPatch`) applies `effects.apply` to its copy with `_rev`
    /// removed and then sets `_rev` to the event's `resultRev`. Mendoza
    /// names a field by its index among the base's sorted keys, so effects
    /// diffed over a body with `_rev` copy the wrong fields there (two
    /// Studio tabs on one document diverged: BUG-TWO-TABS).
    #[test]
    fn effects_apply_to_a_copy_without_rev_as_studio_does() {
        let before = json(
            r#"{"_id":"a","_type":"author","_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-01T00:00:00Z","_rev":"r1","name":"Ada","role":"editor","bio":"x"}"#,
        );
        let after = json(
            r#"{"_id":"a","_type":"author","_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-01T00:00:01Z","_rev":"r2","name":"Ada","role":"writer","bio":"x"}"#,
        );
        let id = "a".parse().unwrap();
        let stored = StoredDocument {
            rev: "r1".parse::<Rev>().unwrap(),
            updated_at: Timestamp::from_micros(0).unwrap(),
            body: before.clone(),
        };
        let write = DocumentWrite {
            id: &id,
            before: Some(&stored),
            after: Some(&after),
            updated_at: Timestamp::from_micros(1).unwrap(),
        };
        let mut effects = Effects::default();
        effects.add(&write).unwrap();
        let stored = json(&effects.into_json());
        let apply = Patch::from_value(stored.get("a").unwrap().get("apply").unwrap()).unwrap();
        assert_eq!(
            apply_patch(&without_rev(&before), &apply)
                .unwrap()
                .to_json_string(),
            without_rev(&after).to_json_string()
        );
    }

    #[test]
    fn effects_apply_and_revert_round_trip() {
        let v1 = json(r#"{"_id":"a","_type":"t","title":"one","n":[1,2]}"#);
        let v2 = json(r#"{"_id":"a","_type":"t","title":"two","n":[1,2,3]}"#);
        round_trip(Some(&v1), Some(&v2));
        round_trip(None, Some(&v1));
        round_trip(Some(&v2), None);
    }
}
