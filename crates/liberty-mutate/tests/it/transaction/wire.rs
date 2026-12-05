//! Decoding `/data/mutate`'s mutation objects into typed [`Mutation`]s:
//! every kind, the errors by index, and round trips from typed parts to
//! wire JSON and back, and from typed mutations to JSON and back.

use liberty_mutate::{
    Delete, DeleteHistory, InvalidDocument, Mutation, MutationDecodeError,
    MutationDecodeErrorKind as Kind, TimeField, decode_mutations, decode_patch_ops,
};
use proptest::prelude::*;
use serde_json::{Value as Json, json};

use super::build::{create, create_if_not_exists, create_or_replace, delete, patch, rev};
use crate::fixtures;

fn decode(wire: &Json) -> Result<Vec<Mutation>, MutationDecodeError> {
    let items = fixtures::doc(wire);
    decode_mutations(items.as_array().unwrap())
}

/// Mutations compare by their debug form (they hold compiled patches).
fn debug(mutations: &[Mutation]) -> String {
    format!("{mutations:#?}")
}

fn delete_by(wire: &Json, purge: bool) -> Mutation {
    let target = match wire.get("id") {
        Some(id) => liberty_mutate::Target::Id(id.as_str().unwrap().parse().unwrap()),
        None => liberty_mutate::Target::Query {
            query: wire["query"].as_str().unwrap().to_owned(),
            params: fixtures::doc(&wire["params"]).as_object().unwrap().clone(),
        },
    };
    let history = if purge {
        DeleteHistory::Purge
    } else {
        DeleteHistory::Keep
    };
    Mutation::Delete(Delete {
        target,
        if_revision_id: wire.get("ifRevisionID").map(|r| rev(r.as_str().unwrap())),
        history,
    })
}

#[test]
fn every_kind_decodes_as_built() {
    let query = json!({"query": "*[_id in $ids]", "params": {"ids": ["a"]}});
    let set = json!({"id": "a", "ifRevisionID": "r1", "set": {"x": 1}, "inc": {"n": 2}});
    let by_query = json!({"query": "*[_type == $t]", "params": {"t": "x"}, "unset": ["y"]});
    let wire = json!([
        {"create": {"_id": "drafts.", "_type": "t"}},
        {"createOrReplace": {"_id": "a", "_type": "t", "b": 1, "a": 2}},
        {"createIfNotExists": {"_id": "a", "_type": "t"}},
        {"delete": {"id": "a"}},
        {"delete": {"id": "a", "ifRevisionID": "r1"}},
        {"delete": {"query": "*[_id in $ids]", "params": {"ids": ["a"]}, "purge": true}},
        {"patch": set},
        {"patch": by_query},
    ]);
    let expected = [
        create(&json!({"_id": "drafts.", "_type": "t"})),
        create_or_replace(&json!({"_id": "a", "_type": "t", "b": 1, "a": 2})),
        create_if_not_exists(&json!({"_id": "a", "_type": "t"})),
        delete("a", None),
        delete("a", Some("r1")),
        delete_by(&query, true),
        patch(set),
        patch(by_query),
    ];
    let decoded = decode(&wire).unwrap();
    assert_eq!(debug(&decoded), debug(&expected));
    let Mutation::CreateOrReplace(doc) = &decoded[1] else {
        panic!("{decoded:?}")
    };
    let keys: Vec<_> = doc
        .body()
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, _)| k.to_string())
        .collect();
    assert_eq!(keys, ["_id", "_type", "b", "a"], "key order is kept");
}

/// Whether an error kind is the expected one.
type Expect = fn(&Kind) -> bool;

#[test]
fn malformed_mutations_fail_with_their_index() {
    let ok = json!({"delete": {"id": "a"}});
    let cases: Vec<(Json, Expect)> = vec![
        (json!(5), |k| matches!(k, Kind::NotAnObject)),
        (json!({}), |k| matches!(k, Kind::KeyCount(0))),
        (json!({"delete": {"id": "a"}, "create": {}}), |k| {
            matches!(k, Kind::KeyCount(2))
        }),
        (
            json!({"update": {}}),
            |k| matches!(k, Kind::UnknownKind(name) if name.as_str() == "update"),
        ),
        (json!({"create": 5}), |k| {
            matches!(k, Kind::InvalidDocument(InvalidDocument::NotAnObject))
        }),
        (json!({"createOrReplace": {"_type": "t"}}), |k| {
            matches!(k, Kind::InvalidDocument(InvalidDocument::MissingId))
        }),
        (json!({"create": {"_id": "a"}}), |k| {
            matches!(k, Kind::InvalidDocument(InvalidDocument::MissingType))
        }),
        // An empty `_type` is none: `@sanity/client`'s client-side check
        // (`!doc._type`); the server's answer is unverified (oracle case
        // `mutate-empty-type`).
        (json!({"create": {"_id": "a", "_type": ""}}), |k| {
            matches!(k, Kind::InvalidDocument(InvalidDocument::MissingType))
        }),
        (json!({"create": {"_type": "t", "_createdAt": "x"}}), |k| {
            matches!(
                k,
                Kind::InvalidDocument(InvalidDocument::InvalidTimestamp(TimeField::CreatedAt))
            )
        }),
        (json!({"delete": {}}), |k| matches!(k, Kind::Malformed(_))),
        // The message says what was expected.
        (
            json!({"delete": 5}),
            |k| matches!(k, Kind::Malformed(m) if m.ends_with("expected a delete object")),
        ),
        (json!({"delete": {"id": "a", "query": "*"}}), |k| {
            matches!(k, Kind::Malformed(_))
        }),
        (json!({"delete": {"id": "a", "extra": 1}}), |k| {
            matches!(k, Kind::Malformed(_))
        }),
        (json!({"delete": {"id": "a", "purge": "yes"}}), |k| {
            matches!(k, Kind::Malformed(_))
        }),
        (json!({"delete": {"id": "not an id"}}), |k| {
            matches!(k, Kind::Malformed(_))
        }),
        (json!({"patch": {"set": {"a": 1}}}), |k| {
            matches!(k, Kind::Malformed(_))
        }),
        (json!({"patch": {"id": "a", "bogus": 1}}), |k| {
            matches!(k, Kind::Malformed(_))
        }),
        (
            json!({"patch": {"id": "a", "diffMatchPatch": {"t": "not a patch"}}}),
            |k| matches!(k, Kind::Patch(_)),
        ),
    ];
    for (bad, expected) in cases {
        let Err(error) = decode(&json!([ok, ok, bad])) else {
            panic!("{bad} decoded");
        };
        assert_eq!(error.index, 2, "{bad}: {error}");
        assert!(expected(&error.kind), "{bad}: {:?}", error.kind);
    }
}

/// An action's `patch` has operations only: they decode to what the same
/// operations decode to inside a mutation, and a target key is refused.
#[test]
fn action_patch_ops_decode_without_a_target() {
    let ops = json!({"set": {"a": 1}, "unset": ["b"], "diffMatchPatch": {"t": "@@ -1,1 +1,1 @@\n-a\n+b\n"}});
    let decoded = decode_patch_ops(&fixtures::doc(&ops)).unwrap();
    let mut whole = ops.clone();
    whole["id"] = json!("a");
    let reference = crate::content_lake::patch(whole).ops;
    assert_eq!(format!("{decoded:?}"), format!("{reference:?}"));
    for bad in [json!({"id": "a", "set": {}}), json!({"bogus": 1}), json!(5)] {
        let error = decode_patch_ops(&fixtures::doc(&bad)).unwrap_err();
        assert!(matches!(error, Kind::Malformed(_)), "{bad}: {error:?}");
    }
}

#[test]
fn no_mutations_decode_to_none() {
    assert!(decode(&json!([])).unwrap().is_empty());
}

/// One mutation as typed parts, and its wire JSON.
fn wire_mutation() -> impl Strategy<Value = (Json, Mutation)> {
    let id = prop::sample::select(&["a", "b", "drafts.a", "versions.r1.a"][..]);
    let guard = prop::option::of(prop::sample::select(&["r0", "r1"][..]));
    let body = (
        id.clone(),
        0..3_i32,
        prop::option::of(Just("2020-01-01T00:00:00Z")),
    )
        .prop_map(|(id, n, at)| {
            let mut doc = json!({"_id": id, "_type": "t", "n": n, "nested": {"k": [n]}});
            if let Some(at) = at {
                doc["_createdAt"] = json!(at);
            }
            doc
        });
    let selection = prop_oneof![
        id.clone().prop_map(|id| json!({"id": id})),
        (0..3_i32).prop_map(|n| json!({"query": "*[n == $n]", "params": {"n": n}})),
    ];
    prop_oneof![
        body.clone()
            .prop_map(|doc| (json!({"create": doc}), create(&doc))),
        Just(json!({"_type": "t"})).prop_map(|doc| (json!({"create": doc}), create(&doc))),
        body.clone()
            .prop_map(|doc| (json!({"createOrReplace": doc}), create_or_replace(&doc))),
        body.prop_map(|doc| (
            json!({"createIfNotExists": doc}),
            create_if_not_exists(&doc)
        )),
        (selection.clone(), guard.clone(), any::<bool>()).prop_map(|(mut sel, guard, purge)| {
            if let Some(rev) = guard {
                sel["ifRevisionID"] = json!(rev);
            }
            let mut wire = sel.clone();
            if purge {
                wire["purge"] = json!(true);
            }
            (json!({"delete": wire}), delete_by(&sel, purge))
        }),
        (selection, guard, 0..3_i32).prop_map(|(mut sel, guard, n)| {
            if let Some(rev) = guard {
                sel["ifRevisionID"] = json!(rev);
            }
            sel["set"] = json!({"m": n, "deep.path": {"x": [n]}});
            sel["diffMatchPatch"] = json!({"title": "@@ -1,1 +1,1 @@\n-a\n+b\n"});
            (json!({"patch": sel}), patch(sel))
        }),
    ]
}

/// Any JSON value, small.
fn any_json() -> impl Strategy<Value = Json> {
    let leaf = prop_oneof![
        Just(Json::Null),
        any::<bool>().prop_map(Json::from),
        (-3..3_i32).prop_map(Json::from),
        prop::sample::select(&["", "a", "create", "delete", "patch", "id", "_id", "_type"][..])
            .prop_map(Json::from),
    ];
    leaf.prop_recursive(4, 32, 4, |inner| {
        let key = prop::sample::select(
            &[
                "create", "delete", "patch", "id", "query", "params", "_id", "_type", "set",
            ][..],
        );
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Json::from),
            prop::collection::btree_map(key, inner, 0..4).prop_map(|m| Json::Object(
                m.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
            )),
        ]
    })
}

proptest! {
    #[test]
    fn typed_parts_encode_and_decode_back(parts in prop::collection::vec(wire_mutation(), 0..6)) {
        let (wire, built): (Vec<Json>, Vec<Mutation>) = parts.into_iter().unzip();
        let decoded = decode(&Json::from(wire)).unwrap();
        prop_assert_eq!(debug(&decoded), debug(&built));
    }

    /// The one writer of typed mutations: what it writes decodes to the
    /// same mutations.
    #[test]
    fn typed_mutations_write_back_to_what_decodes_to_them(
        parts in prop::collection::vec(wire_mutation(), 0..6),
    ) {
        let (wire, _): (Vec<Json>, Vec<Mutation>) = parts.into_iter().unzip();
        let decoded = decode(&Json::from(wire)).unwrap();
        let written: Json = serde_json::to_value(&decoded).unwrap();
        prop_assert_eq!(debug(&decode(&written).unwrap()), debug(&decoded));
    }

    #[test]
    fn decoder_never_panics(items in prop::collection::vec(any_json(), 0..4)) {
        if let Err(error) = decode(&Json::from(items.clone())) {
            prop_assert!(error.index < items.len());
        }
    }
}
