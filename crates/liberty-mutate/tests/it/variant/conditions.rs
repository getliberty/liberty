//! Variant ID, condition validation, length limits, and source error propagation tests.

use std::collections::BTreeMap;

use liberty_core::{DocumentId, VariantId, VariantIdError};
use liberty_mutate::{
    Conditions, StoredDocument, TxnSource, TxnView, VariantAction, VariantBundle,
    VariantDocumentAction, VariantDocumentCreate, VariantError, VariantPlanError, plan_variant,
};
use liberty_value::Object;
use serde_json::json;

use super::support::{def_doc, did, unwrap_variant_err, vid};
use crate::fixtures;
use crate::transaction::memory::Memory;

#[test]
fn variant_id_must_be_one_segment() {
    for good in ["Ab12cd34", "loyal-us", "tier_1", "a", &"x".repeat(117)] {
        assert!(good.parse::<VariantId>().is_ok(), "should accept {good:?}");
    }
    assert_eq!("".parse::<VariantId>(), Err(VariantIdError::Empty));
    assert_eq!(
        "a.b".parse::<VariantId>(),
        Err(VariantIdError::InvalidCharacter('.'))
    );
    assert_eq!(
        "_.variants.a".parse::<VariantId>(),
        Err(VariantIdError::InvalidCharacter('.'))
    );
    assert_eq!(
        "a/b".parse::<VariantId>(),
        Err(VariantIdError::InvalidCharacter('/'))
    );
    assert_eq!(
        "a b".parse::<VariantId>(),
        Err(VariantIdError::InvalidCharacter(' '))
    );
    assert_eq!(
        "x".repeat(118).parse::<VariantId>(),
        Err(VariantIdError::TooLong)
    );
}

#[test]
fn condition_key_pattern_and_reserved_prefixes() {
    let valid_max = format!("a{}", "b".repeat(63));
    for key in [
        "a",
        "audience",
        "locale_us",
        "tier-1",
        "a0_b-9",
        valid_max.as_str(),
    ] {
        let mut map = BTreeMap::new();
        map.insert(key.to_owned(), "val".to_owned());
        assert!(
            Conditions::try_from_map(map).is_ok(),
            "key {key:?} should be valid"
        );
    }

    let too_long = format!("a{}", "b".repeat(64));
    for bad in [
        "",
        "_reserved",
        "_type",
        "$reserved",
        "$env",
        "Audience",
        "UPPER",
        "1digit",
        "-dash",
        "a.b",
        "a b",
        "a/b",
        too_long.as_str(),
    ] {
        let mut map = BTreeMap::new();
        map.insert(bad.to_owned(), "val".to_owned());
        assert!(
            matches!(
                Conditions::try_from_map(map),
                Err(VariantError::InvalidConditionKey { key }) if key == bad
            ),
            "key {bad:?} must be rejected"
        );
    }
}

#[test]
fn condition_value_non_empty() {
    assert!(Conditions::try_from_map(BTreeMap::new()).is_ok());
    assert!(Conditions::empty().is_empty());

    let mut ok = BTreeMap::new();
    ok.insert("locale".to_owned(), "fr-FR".to_owned());
    ok.insert("label".to_owned(), "français-日本語".to_owned());
    assert!(Conditions::try_from_map(ok).is_ok());

    let mut empty_val = BTreeMap::new();
    empty_val.insert("audience".to_owned(), String::new());
    assert!(matches!(
        Conditions::try_from_map(empty_val),
        Err(VariantError::EmptyConditionValue { key }) if key == "audience"
    ));
}

#[test]
fn source_error_is_typed_and_never_dropped() {
    #[derive(Debug, PartialEq, Eq)]
    struct CustomFault(u16);

    struct FailingSource;
    impl TxnSource for FailingSource {
        type Error = CustomFault;

        fn document(&mut self, _id: &DocumentId) -> Result<Option<StoredDocument>, Self::Error> {
            Err(CustomFault(503))
        }

        fn select(
            &mut self,
            _query: &str,
            _params: &Object,
            _view: &TxnView<'_>,
            _limit: usize,
        ) -> Result<Vec<DocumentId>, Self::Error> {
            Err(CustomFault(503))
        }
    }

    let action = VariantAction::DefinitionDelete {
        id: vid("v1"),
        if_revision: None,
    };
    let err = plan_variant(&action, &mut FailingSource).expect_err("source error must propagate");
    assert!(matches!(err, VariantPlanError::Source(CustomFault(503))));
}

#[test]
fn document_id_length_limit_and_invalid_body_are_typed_errors() {
    // 100-byte published id + 30-byte "versions.<20-hex>." prefix exceeds 128 bytes.
    let long_pub = did(&"a".repeat(100));
    let err = VariantBundle::Published
        .document_id(&long_pub, &vid("fr"))
        .expect_err("over-128-byte derived id must fail");
    assert!(matches!(err, VariantError::InvalidDocumentId(_)));

    // Non-object or missing `_type` inline document fails with InvalidDocument.
    let mut mem = Memory::with(&[def_doc("fr")]);
    let missing_type = VariantAction::Document(VariantDocumentAction::Create {
        published_id: did("post-1"),
        variant_id: vid("fr"),
        bundle: VariantBundle::Drafts,
        source: VariantDocumentCreate::Document {
            document: fixtures::doc(&json!({"title": "No type"})),
        },
    });
    assert!(matches!(
        unwrap_variant_err(plan_variant(&missing_type, &mut mem).expect_err("missing _type")),
        VariantError::InvalidDocument(_)
    ));

    // Non-object metadata on DefinitionCreate is rejected.
    let bad_meta = VariantAction::DefinitionCreate {
        id: vid("v-meta"),
        conditions: Conditions::empty(),
        priority: 0,
        metadata: Some(fixtures::doc(&json!("not-an-object"))),
    };
    assert!(matches!(
        unwrap_variant_err(plan_variant(&bad_meta, &mut mem).expect_err("bad metadata")),
        VariantError::InvalidDefinitionField {
            field: "metadata",
            ..
        }
    ));
}
