//! `sanity::` and `releases::`: Sanity's document-id conventions, ported from
//! groq-js 03efc92 `src/evaluator/functions/{sanity,releases}.ts`.
//!
//! Ids: `x` is published, `drafts.x` its draft, `versions.<release>.x` its
//! version in a release (a release name has no `.`). groq-js reads no
//! perspective in these functions; the [`DocumentSource`] already applied
//! [`EvalContext::perspective`](crate::EvalContext::perspective) to `*`.

use std::sync::Arc;

use liberty_core::{DRAFTS_PREFIX, VARIANT_DOCUMENT_PREFIX, VERSIONS_PREFIX};

use super::{Call, Library};
use crate::Error;
use crate::eval::{Evaluator, text_bytes};
use crate::source::{Constraint, DocumentSource, ScanRequest};
use crate::value::{Object, Value};

/// The `_type` of a release document (groq-js `releases.ts:14`).
const RELEASE_TYPE: &str = "system.release";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SanityFunc {
    ProjectId,
    Dataset,
    VersionOf,
    PartOfRelease,
    PartOfVariant,
}

pub(crate) struct SanityLib;

impl Library for SanityLib {
    type Func = SanityFunc;

    fn call<S: DocumentSource + ?Sized>(
        func: Self::Func,
        call: &Call<'_, '_>,
        ev: &mut Evaluator<'_, S>,
    ) -> Result<Value, Error> {
        // `projectId`/`dataset` ignore their arguments (`sanity.ts:6-19`).
        let scope = ev.context().sanity.as_ref();
        match func {
            SanityFunc::ProjectId => {
                Ok(scope.map_or(Value::Null, |s| Value::String(s.project_id.clone())))
            }
            SanityFunc::Dataset => {
                Ok(scope.map_or(Value::Null, |s| Value::String(s.dataset.clone())))
            }
            SanityFunc::VersionOf => {
                let [id] = call.args()?;
                let id = ev.eval(id, call.scope)?;
                ev.read(compared_with_id(&id, call.scope.this))?;
                Ok(version_of(&id, call.scope.this))
            }
            SanityFunc::PartOfRelease => {
                let [release] = call.args()?;
                let release = ev.eval(release, call.scope)?;
                ev.read(compared_with_id(&release, call.scope.this))?;
                Ok(part_of_release(&release, call.scope.this))
            }
            SanityFunc::PartOfVariant => {
                let [variant] = call.args()?;
                let variant = ev.eval(variant, call.scope)?;
                ev.read(compared_with_variant(&variant, call.scope.this))?;
                Ok(part_of_variant(&variant, call.scope.this))
            }
        }
    }
}

/// `sanity::versionOf(id)` against `@` (groq-js `sanity.ts:22-56`): whether
/// `@._id` is `id`, `drafts.<id>` or `versions.<release>.<id>`. Null when
/// `id` is not a string or `@` has no string `_id`. `O(|_id|)`, no
/// allocation.
pub(crate) fn version_of(id: &Value, this: &Value) -> Value {
    let (Some(base), Some(doc_id)) = (id.as_str(), document_id(this)) else {
        return Value::Null;
    };
    let draft = doc_id.strip_prefix(DRAFTS_PREFIX) == Some(base);
    let version = release_and_base(doc_id).is_some_and(|(_, rest)| rest == base);
    Value::Bool(doc_id == base || draft || version)
}

/// `sanity::partOfRelease(release)` against `@` (groq-js `sanity.ts:59-76`):
/// whether `@._id` is `versions.<release>.<anything>`. Null when `release`
/// is not a string or `@` has no string `_id`. `O(|_id|)`.
pub(crate) fn part_of_release(release: &Value, this: &Value) -> Value {
    let (Some(release), Some(doc_id)) = (release.as_str(), document_id(this)) else {
        return Value::Null;
    };
    Value::Bool(release_and_base(doc_id).is_some_and(|(name, _)| name == release))
}

/// `sanity::partOfVariant(variantId)` against `@` (server-only, OQ-26):
/// true when `@._system.variants[0]._ref`, or legacy `@._system.variant._ref`,
/// equals `_.variants.<variantId>`. Null when `variantId` is not a string or
/// `@` is not an object. `O(|variantId|)`, no allocation.
pub(crate) fn part_of_variant(variant: &Value, this: &Value) -> Value {
    let (Some(variant), Some(obj)) = (variant.as_str(), this.as_object()) else {
        return Value::Null;
    };
    let matched = variant_ref(obj)
        .and_then(|vref| vref.strip_prefix(VARIANT_DOCUMENT_PREFIX))
        .is_some_and(|id| id == variant);
    Value::Bool(matched)
}

/// Bytes comparing `text` with `@._id` reads at most (a few comparisons,
/// each up to the shorter text).
fn compared_with_id(text: &Value, this: &Value) -> usize {
    let id = document_id(this).map_or(0, str::len);
    text_bytes(text).min(id).saturating_mul(2)
}

/// Bytes comparing `text` with `@._system`'s variant reference reads at most.
fn compared_with_variant(text: &Value, this: &Value) -> usize {
    let vref = this.as_object().and_then(variant_ref).map_or(0, str::len);
    text_bytes(text).min(vref).saturating_mul(2)
}

/// Reads `_system.variants[0]._ref`, falling back to legacy `_system.variant._ref`
/// (`getDocumentVersionVariantId`). `O(1)`.
fn variant_ref(doc: &Object) -> Option<&str> {
    let system = doc.get("_system")?.as_object()?;
    let primary = system
        .get("variants")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_object)
        .and_then(|entry| entry.get("_ref"))
        .and_then(Value::as_str);
    primary.or_else(|| {
        system
            .get("variant")
            .and_then(Value::as_object)
            .and_then(|entry| entry.get("_ref"))
            .and_then(Value::as_str)
    })
}

fn document_id(this: &Value) -> Option<&str> {
    this.as_object()?.get("_id")?.as_str()
}

/// `versions.<release>.<rest>` split at its first two dots: groq-js's
/// `components.length >= 3 && components[0] === 'versions'` with
/// `components[1]` and `components.slice(2).join('.')`.
fn release_and_base(doc_id: &str) -> Option<(&str, &str)> {
    doc_id.strip_prefix(VERSIONS_PREFIX)?.split_once('.')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReleasesFunc {
    All,
}

pub(crate) struct ReleasesLib;

impl Library for ReleasesLib {
    type Func = ReleasesFunc;

    /// `releases::all()` (groq-js `releases.ts`): `*` filtered to
    /// `_type == "system.release"`, in scan order. The type filter is pushed
    /// to the source and re-applied unless the source guarantees it.
    /// `O(documents scanned)`; only matches are kept.
    fn call<S: DocumentSource + ?Sized>(
        func: Self::Func,
        _call: &Call<'_, '_>,
        ev: &mut Evaluator<'_, S>,
    ) -> Result<Value, Error> {
        match func {
            ReleasesFunc::All => {
                let request = ScanRequest {
                    constraints: vec![Constraint::TypeIn(vec![Arc::from(RELEASE_TYPE)])],
                    ..ScanRequest::default()
                };
                let scan = ev.source().scan(&request)?;
                let mut releases = Vec::new();
                for document in scan.docs {
                    let document = document?;
                    ev.tick()?;
                    if scan.guarantee.filtered()
                        || request.constraints.iter().all(|c| c.matches(&document))
                    {
                        ev.output(1)?;
                        releases.push(document);
                    }
                }
                Ok(Value::array(releases))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{part_of_release, part_of_variant, version_of};
    use crate::value::Value;

    fn doc(id: &str) -> Value {
        Value::from(json!({"_id": id}))
    }

    #[test]
    fn version_of_matches_published_draft_and_versions() {
        let base = Value::from("book1");
        for id in ["book1", "drafts.book1", "versions.sale.book1"] {
            assert_eq!(version_of(&base, &doc(id)), Value::Bool(true), "{id}");
        }
        for id in [
            "book2",
            "drafts.book2",
            "versions.book1",
            "versions.a.b.book1",
            "xdrafts.book1",
        ] {
            assert_eq!(version_of(&base, &doc(id)), Value::Bool(false), "{id}");
        }
        let dotted = Value::from("a.b");
        assert_eq!(version_of(&dotted, &doc("drafts.a.b")), Value::Bool(true));
        assert_eq!(
            version_of(&dotted, &doc("versions.r.a.b")),
            Value::Bool(true)
        );
    }

    #[test]
    fn part_of_release_matches_the_release_name() {
        let sale = Value::from("sale");
        assert_eq!(
            part_of_release(&sale, &doc("versions.sale.book1")),
            Value::Bool(true)
        );
        assert_eq!(
            part_of_release(&sale, &doc("versions.sale.a.b")),
            Value::Bool(true)
        );
        assert_eq!(
            part_of_release(&sale, &doc("versions.sale")),
            Value::Bool(false)
        );
        assert_eq!(
            part_of_release(&sale, &doc("drafts.sale.x")),
            Value::Bool(false)
        );
        assert_eq!(part_of_release(&sale, &doc("sale")), Value::Bool(false));
    }

    #[test]
    fn mismatched_types_are_null() {
        let book = doc("book1");
        for bad in [
            Value::Null,
            Value::from(true),
            Value::from(1.0),
            Value::array(Vec::new()),
        ] {
            assert_eq!(version_of(&bad, &book), Value::Null);
            assert_eq!(part_of_release(&bad, &book), Value::Null);
        }
        let s = Value::from("book1");
        for this in [
            Value::Null,
            Value::from("book1"),
            Value::from(json!({"_id": 1})),
            Value::from(json!({})),
        ] {
            assert_eq!(version_of(&s, &this), Value::Null);
            assert_eq!(part_of_release(&s, &this), Value::Null);
        }
    }

    #[test]
    fn part_of_variant_matches_the_variant_ref() {
        let v1 = Value::from("alpha");
        let v2 = Value::from("beta");
        let full_ref = Value::from("_.variants.alpha");
        let matching = Value::from(json!({
            "_id": "versions.scope1.book1",
            "_system": {
                "group": {"_ref": "book1", "_weak": true},
                "variants": [{"_key": "alpha", "_ref": "_.variants.alpha"}]
            }
        }));
        assert_eq!(part_of_variant(&v1, &matching), Value::Bool(true));
        assert_eq!(part_of_variant(&v2, &matching), Value::Bool(false));
        assert_eq!(part_of_variant(&full_ref, &matching), Value::Bool(false));
        assert_eq!(part_of_variant(&v1, &doc("book1")), Value::Bool(false));

        let empty_variants = Value::from(json!({
            "_id": "versions.scope1.book1",
            "_system": {"variants": []}
        }));
        assert_eq!(part_of_variant(&v1, &empty_variants), Value::Bool(false));

        // Primary `variants[0]._ref` takes precedence over legacy `variant._ref`.
        let both = Value::from(json!({
            "_id": "versions.scope1.book1",
            "_system": {
                "variants": [{"_key": "beta", "_ref": "_.variants.beta"}],
                "variant": {"_ref": "_.variants.alpha"}
            }
        }));
        assert_eq!(part_of_variant(&v2, &both), Value::Bool(true));
        assert_eq!(part_of_variant(&v1, &both), Value::Bool(false));
    }

    #[test]
    fn part_of_variant_legacy_field() {
        let v1 = Value::from("alpha");
        let v2 = Value::from("beta");
        let legacy = Value::from(json!({
            "_id": "versions.scope1.book1",
            "_system": {"variant": {"_ref": "_.variants.alpha"}}
        }));
        assert_eq!(part_of_variant(&v1, &legacy), Value::Bool(true));
        assert_eq!(part_of_variant(&v2, &legacy), Value::Bool(false));

        // Empty `variants` falls back to legacy `variant._ref`.
        let fallback = Value::from(json!({
            "_id": "versions.scope1.book1",
            "_system": {"variants": [], "variant": {"_ref": "_.variants.alpha"}}
        }));
        assert_eq!(part_of_variant(&v1, &fallback), Value::Bool(true));
    }

    #[test]
    fn part_of_variant_mismatched_types_are_null() {
        let variant_doc = Value::from(json!({
            "_id": "versions.scope1.book1",
            "_system": {"variants": [{"_key": "alpha", "_ref": "_.variants.alpha"}]}
        }));
        for bad in [
            Value::Null,
            Value::from(true),
            Value::from(1.0),
            Value::array(Vec::new()),
            Value::from(json!({})),
        ] {
            assert_eq!(part_of_variant(&bad, &variant_doc), Value::Null);
        }
        let v = Value::from("alpha");
        for this in [
            Value::Null,
            Value::from("alpha"),
            Value::from(1.0),
            Value::array(Vec::new()),
        ] {
            assert_eq!(part_of_variant(&v, &this), Value::Null);
        }
    }
}
