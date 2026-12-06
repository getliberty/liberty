//! What a document's effects (`txn_log.effects`, listener `effects`) are
//! diffed over: its body **without the root `_rev`**. Studio applies
//! `effects.apply` to its copy with `_rev` removed and then sets `_rev` to
//! the event's `resultRev` (`@sanity/mutator` `applyToHead`, the history
//! `Aligner`, `applyMendozaPatch`); mendoza names a field by its index
//! among the base's sorted keys, so a patch diffed over a body with `_rev`
//! copies the wrong fields there, silently (BUG-TWO-TABS). Every producer
//! ([`effects_of`]) and every consumer ([`apply_effect`]) goes through here.

use std::borrow::Cow;

use liberty_core::Rev;
use liberty_mendoza::{Error, Patch, apply_patch, create_double_patch, create_patch};
use liberty_value::{Object, Str, Value};

/// The root key effects never name. (System field names have no shared
/// home yet: audit `cross/system-field-literals`.)
const REV: &str = "_rev";

/// `(apply, revert)` from `before` to `after` (`Null`: no document), both
/// without their `_rev`. An update is one differ pass for both directions;
/// a create or delete is the patch from or to `null` each way, so a
/// delete's `apply` is the literal `null` (the listener reads its kind
/// from that). O(the edit) when the bodies share structure, plus O(root
/// fields) for each copy without `_rev`.
pub fn effects_of(before: &Value, after: &Value) -> Result<(Patch, Patch), Error> {
    let (before, after) = (without_rev(before), without_rev(after));
    match (before.as_ref(), after.as_ref()) {
        (Value::Null, after) => Ok((
            create_patch(&Value::Null, after)?,
            create_patch(after, &Value::Null)?,
        )),
        (before, Value::Null) => Ok((
            create_patch(before, &Value::Null)?,
            create_patch(&Value::Null, before)?,
        )),
        (before, after) => create_double_patch(before, after),
    }
}

/// One document's effects in their wire shape, `{"apply":[…],"revert":[…]}`
/// ([`effects_of`]'s pair, in that key order): what `txn_log.effects`
/// stores per document and listener and history events carry. The one
/// place that shape is built; write it with `Value::write_json`, which
/// writes numbers as `JSON.stringify` does. Same cost as [`effects_of`].
pub fn effects_value(before: &Value, after: &Value) -> Result<Value, Error> {
    let (apply, revert) = effects_of(before, after)?;
    let mut pair = Object::new();
    pair.insert("apply", apply.to_value());
    pair.insert("revert", revert.to_value());
    Ok(Value::Object(pair))
}

/// `patch` (one side of a document's effects) applied to `body` (`Null`:
/// no document) as Studio applies it: to the body without `_rev`, the
/// result (unless `Null`) then at revision `rev`, its `_rev` last as
/// Studio's `{...next, _rev}` puts it. O(patch work + root fields).
pub fn apply_effect(body: &Value, patch: &Patch, rev: &Rev) -> Result<Value, Error> {
    let mut next = apply_patch(&without_rev(body), patch)?;
    if let Value::Object(object) = &mut next {
        object.insert(REV, Value::String(Str::new(rev.as_str())));
    }
    Ok(next)
}

/// `body` without its root `_rev`: borrowed when it has none, else one
/// allocation of the root's other entries (`Object::without`; the values
/// are shared). O(root fields).
pub(crate) fn without_rev(body: &Value) -> Cow<'_, Value> {
    match body {
        Value::Object(object) if object.get(REV).is_some() => {
            Cow::Owned(Value::Object(object.without(REV)))
        }
        body => Cow::Borrowed(body),
    }
}

#[cfg(test)]
mod tests {
    use super::{apply_effect, effects_of, effects_value, without_rev};
    use liberty_core::Rev;
    use liberty_value::Value;

    fn json(text: &str) -> Value {
        text.parse().unwrap()
    }

    fn rev(text: &str) -> Rev {
        text.parse().unwrap()
    }

    const V1: &str = r#"{"_id":"a","_type":"author","_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-01T00:00:00Z","_rev":"r1","name":"Ada","role":"editor","bio":"x"}"#;
    const V2: &str = r#"{"_id":"a","_type":"author","_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-01T00:00:01Z","_rev":"r2","name":"Ada","role":"writer","bio":"x"}"#;

    /// The patches never name `_rev`: applied to the bodies without it (as
    /// Studio does) they give the other body without it.
    #[test]
    fn effects_are_diffed_without_rev() {
        let (v1, v2) = (json(V1), json(V2));
        let (apply, revert) = effects_of(&v1, &v2).unwrap();
        let text = |value: &Value| value.to_json_string();
        let studio =
            |body: &Value, patch| liberty_mendoza::apply_patch(&without_rev(body), patch).unwrap();
        assert_eq!(text(&studio(&v1, &apply)), text(&without_rev(&v2)));
        assert_eq!(text(&studio(&v2, &revert)), text(&without_rev(&v1)));
    }

    #[test]
    fn a_body_without_rev_is_borrowed() {
        let body = json(r#"{"_id":"a","_type":"t"}"#);
        assert!(matches!(without_rev(&body), std::borrow::Cow::Borrowed(_)));
        assert!(matches!(without_rev(&json(V1)), std::borrow::Cow::Owned(_)));
    }

    #[test]
    fn applying_sets_the_revision_it_leads_to() {
        let (v1, v2) = (json(V1), json(V2));
        let (apply, revert) = effects_of(&v1, &v2).unwrap();
        let after = apply_effect(&v1, &apply, &rev("r2")).unwrap();
        assert_eq!(after.get("_rev").and_then(Value::as_str), Some("r2"));
        assert_eq!(after.get("role").and_then(Value::as_str), Some("writer"));
        let before = apply_effect(&v2, &revert, &rev("r1")).unwrap();
        assert_eq!(before.get("_rev").and_then(Value::as_str), Some("r1"));
        assert_eq!(
            without_rev(&before).to_json_string(),
            without_rev(&v1).to_json_string()
        );
    }

    #[test]
    fn a_create_and_a_delete_lead_from_and_to_null() {
        let v1 = json(V1);
        let (apply, revert) = effects_of(&Value::Null, &v1).unwrap();
        let created = apply_effect(&Value::Null, &apply, &rev("r1")).unwrap();
        assert_eq!(created.get("_rev").and_then(Value::as_str), Some("r1"));
        assert_eq!(
            without_rev(&created).to_json_string(),
            without_rev(&v1).to_json_string()
        );
        assert!(matches!(
            apply_effect(&v1, &revert, &rev("r0")).unwrap(),
            Value::Null
        ));
        let (delete, _) = effects_of(&v1, &Value::Null).unwrap();
        assert!(matches!(
            delete.ops(),
            [liberty_mendoza::Op::Value(Value::Null)]
        ));
    }

    /// The wire pair: `apply` then `revert`, numbers as `JSON.stringify`
    /// writes them.
    #[test]
    fn effects_value_is_the_apply_revert_pair() {
        let after = json(r#"{"_id":"a","n":[1e-6,1e17,9007199254740994]}"#);
        let text = effects_value(&Value::Null, &after)
            .unwrap()
            .to_json_string();
        assert_eq!(
            text,
            r#"{"apply":[0,{"_id":"a","n":[0.000001,100000000000000000,9007199254740994]}],"revert":[0,null]}"#
        );
    }
}
