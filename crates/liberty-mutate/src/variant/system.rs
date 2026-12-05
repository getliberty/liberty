//! Server-managed `_system` fields, variant body rewriting, and patch-path
//! mutability guards for content variants.

use liberty_core::{DocumentId, ReleaseId, VariantId};
use liberty_value::{Array, MAX_SAFE_INTEGER, Object, Value};

use super::conditions::Conditions;
use super::error::VariantError;
use super::model::VariantBundle;
use crate::path::Expr;
use crate::transaction::{StripSet, copy_without_fields};
use crate::{CompiledPatch, InvalidDocument, Semantics, Target};

/// Whether a variant document body came directly from a client payload or was
/// derived by the server from an existing stored document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BodyOrigin {
    /// Client-supplied body (`document.variant.create` Form A): keep client
    /// `_createdAt` and `_updatedAt` so [`crate::Document::from_client`] validates them.
    Client,
    /// Server-derived copy (`Copy`, `Publish`, `Unpublish`, `Edit` seed): strip
    /// `_updatedAt` so the transaction stamps the write time.
    Derived,
}

/// Rejects query patches and any step whose path fails `allowed`.
pub(super) fn check_patch_paths(
    patch: &CompiledPatch,
    allowed: fn(&Expr) -> bool,
) -> Result<(), VariantError> {
    if matches!(patch.target(), Target::Query { .. }) {
        return Err(VariantError::InvalidPatchPath {
            path: "<query>".to_owned(),
        });
    }
    for step in patch.steps(Semantics::ContentLake) {
        if !allowed(step.path.expr()) {
            return Err(VariantError::InvalidPatchPath {
                path: step.path.source().to_owned(),
            });
        }
    }
    Ok(())
}

/// `ACTIONS.md`: only `conditions`, `conditions.*`, `priority`, `metadata`, `metadata.*`.
pub(super) fn is_mutable_definition_expr(expr: &Expr) -> bool {
    match expr {
        Expr::Attribute(name) => matches!(name.as_str(), "conditions" | "priority" | "metadata"),
        Expr::Path(nodes) => match nodes.as_slice() {
            [only] => is_mutable_definition_expr(only),
            [Expr::Attribute(root), ..] => matches!(root.as_str(), "conditions" | "metadata"),
            _ => false,
        },
        Expr::Union(nodes) => !nodes.is_empty() && nodes.iter().all(is_mutable_definition_expr),
        Expr::SelfRef
        | Expr::Index(_)
        | Expr::Range(_)
        | Expr::Recursive(_)
        | Expr::Constraint(_) => false,
    }
}

/// Validates and converts an integer `priority` within `±MAX_SAFE_INTEGER` so
/// its IEEE 754 `f64` representation in [`Value::Number`] is exact.
pub(super) fn priority_to_value(priority: i64) -> Result<Value, VariantError> {
    if !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&priority) {
        return Err(VariantError::InvalidDefinitionField {
            field: "priority",
            reason: "must be within safe integer range",
        });
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "checked above to lie within ±MAX_SAFE_INTEGER (2^53 - 1), where f64 is exact"
    )]
    Ok(Value::Number(priority as f64))
}

/// Validates a variant definition document's mutable fields after a patch.
pub(super) fn validate_definition_body(doc: &Value) -> Result<(), VariantError> {
    let conditions = doc
        .get("conditions")
        .ok_or(VariantError::InvalidDefinitionField {
            field: "conditions",
            reason: "must be present",
        })?;
    Conditions::validate_value(conditions)?;
    #[expect(
        clippy::cast_precision_loss,
        reason = "MAX_SAFE_INTEGER (2^53 - 1) is exact in IEEE 754 f64"
    )]
    let max_priority = MAX_SAFE_INTEGER as f64;
    match doc.get("priority") {
        Some(Value::Number(n)) if n.is_finite() && n.abs() <= max_priority => {}
        _ => {
            return Err(VariantError::InvalidDefinitionField {
                field: "priority",
                reason: "must be a finite number within safe integer range",
            });
        }
    }
    if let Some(meta) = doc.get("metadata")
        && !matches!(meta, Value::Object(_))
    {
        return Err(VariantError::InvalidDefinitionField {
            field: "metadata",
            reason: "must be an object",
        });
    }
    Ok(())
}

/// Resolved coordinates of a variant document, carrying its already-computed
/// `scope` so `scope_id` is never hashed twice.
#[derive(Clone, Copy)]
pub(super) struct VariantTarget<'a> {
    pub(super) published_id: &'a DocumentId,
    pub(super) variant_id: &'a VariantId,
    pub(super) bundle: &'a VariantBundle,
    pub(super) scope: &'a ReleaseId,
    pub(super) doc_id: &'a DocumentId,
}

/// Rewrites `body` for a variant document: strips `_id`, `_system`, `_rev` (and
/// `_updatedAt` for [`BodyOrigin::Derived`]), sets `_id` to `target.doc_id`, and
/// writes the server-generated `_system` using the already-computed `target.scope`.
///
/// Cost: O(top-level keys); nested values are O(1) shared clones.
pub(super) fn rewrite_variant_body(
    body: &Value,
    target: VariantTarget<'_>,
    origin: BodyOrigin,
    mark_delete: bool,
) -> Result<Value, VariantError> {
    let Some(object) = body.as_object() else {
        return Err(VariantError::InvalidDocument(InvalidDocument::NotAnObject));
    };
    let system = build_variant_system(target, mark_delete)?;
    let strip = match origin {
        BodyOrigin::Client => StripSet::VariantClient,
        BodyOrigin::Derived => StripSet::VariantDerived,
    };
    let mut built = copy_without_fields(object, strip);
    built.insert("_id", Value::from(target.doc_id.to_string()));
    built.insert("_system", system);
    Ok(Value::Object(built.build()))
}

/// Builds the authoritative server-managed `_system` object (`DocumentSystem`,
/// `EDITING.md` §1).
fn build_variant_system(
    target: VariantTarget<'_>,
    mark_delete: bool,
) -> Result<Value, VariantError> {
    let def_id = target.variant_id.document_id();

    let mut variant_ref = Object::builder();
    variant_ref.insert("_key", Value::from(target.variant_id.as_str()));
    variant_ref.insert("_ref", Value::from(def_id.to_string()));
    let mut variants = Array::builder();
    variants.push(Value::Object(variant_ref.build()));

    let mut system = Object::builder();
    system.insert("group", weak_ref(&target.published_id.to_string()));
    system.insert("variants", Value::Array(variants.build()));
    system.insert("scopeId", Value::from(target.scope.as_str()));
    match target.bundle {
        VariantBundle::Published => {
            let draft_id =
                VariantBundle::Drafts.document_id(target.published_id, target.variant_id)?;
            system.insert("draft", weak_ref(&draft_id.to_string()));
        }
        VariantBundle::Drafts => {
            system.insert("bundleId", Value::from("drafts"));
        }
        VariantBundle::Release(release_id) => {
            system.insert("bundleId", Value::from(release_id.as_str()));
            system.insert("release", weak_ref(&release_id.document_id_text()));
        }
    }
    if mark_delete {
        system.insert("delete", Value::Bool(true));
    }
    Ok(Value::Object(system.build()))
}

fn weak_ref(target: &str) -> Value {
    let mut obj = Object::builder();
    obj.insert("_ref", Value::from(target));
    obj.insert("_weak", Value::Bool(true));
    Value::Object(obj.build())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrite_variant_body_applies_client_vs_derived_strip_sets() {
        let published_id: DocumentId = "post-1".parse().unwrap();
        let variant_id: VariantId = "fr".parse().unwrap();
        let bundle = VariantBundle::Drafts;
        let scope: ReleaseId = "scope1".parse().unwrap();
        let doc_id = bundle.document_id(&published_id, &variant_id).unwrap();
        let target = VariantTarget {
            published_id: &published_id,
            variant_id: &variant_id,
            bundle: &bundle,
            scope: &scope,
            doc_id: &doc_id,
        };
        let body: Value = r#"{"_type":"article","_id":"old","_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-02T00:00:00Z","_rev":"r1","_system":{"forged":true},"title":"Hi"}"#
            .parse()
            .unwrap();

        let expected_id = doc_id.to_string();
        let client = rewrite_variant_body(&body, target, BodyOrigin::Client, false).unwrap();
        assert_eq!(
            client.get("_id").and_then(Value::as_str),
            Some(expected_id.as_str())
        );
        assert_eq!(
            client.get("_createdAt").and_then(Value::as_str),
            Some("2026-01-01T00:00:00Z")
        );
        assert_eq!(
            client.get("_updatedAt").and_then(Value::as_str),
            Some("2026-01-02T00:00:00Z")
        );
        assert!(client.get("_rev").is_none());
        assert!(
            client
                .get("_system")
                .and_then(|s| s.get("forged"))
                .is_none()
        );
        assert_eq!(
            client
                .get("_system")
                .and_then(|s| s.get("bundleId"))
                .and_then(Value::as_str),
            Some("drafts")
        );

        let derived = rewrite_variant_body(&body, target, BodyOrigin::Derived, false).unwrap();
        assert_eq!(
            derived.get("_id").and_then(Value::as_str),
            Some(expected_id.as_str())
        );
        assert_eq!(
            derived.get("_createdAt").and_then(Value::as_str),
            Some("2026-01-01T00:00:00Z")
        );
        assert!(derived.get("_updatedAt").is_none());
        assert!(derived.get("_rev").is_none());
        assert!(
            derived
                .get("_system")
                .and_then(|s| s.get("forged"))
                .is_none()
        );
    }
}
