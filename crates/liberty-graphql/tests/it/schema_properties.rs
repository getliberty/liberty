//! Building never panics: any JSON shaped like a deploy specification
//! either builds or answers a typed `SpecError`; the diff of any schema
//! that builds with itself is empty, and swapping two schemas mirrors what
//! one adds and the other removes.

use liberty_graphql::{
    BreakingChangeType, DangerousChangeType, ExecutableSchema, SchemaChanges, diff,
};
use proptest::prelude::*;
use serde_json::{Value, json};

use crate::schema::parse;

fn name() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("Post".to_owned()),
        Just("String".to_owned()),
        Just("Datetime".to_owned()),
        Just("Document".to_owned()),
        Just("__x".to_owned()),
        "[A-Za-z_][A-Za-z0-9_]{0,6}",
        ".{0,4}",
    ]
}

fn field() -> impl Strategy<Value = Value> {
    (
        name(),
        name(),
        any::<bool>(),
        any::<bool>(),
        any::<Option<bool>>(),
    )
        .prop_map(|(field_name, ty, list, raw, nullable)| {
            let mut f = json!({"fieldName": field_name, "isRawAlias": raw});
            if list {
                f["kind"] = json!("List");
                f["children"] = json!({"type": ty});
            } else {
                f["type"] = json!(ty);
            }
            if let Some(n) = nullable {
                f["isNullable"] = json!(n);
            }
            f
        })
}

fn fields() -> impl Strategy<Value = Vec<Value>> {
    prop::collection::vec(field(), 0..4)
}

fn type_def() -> impl Strategy<Value = Value> {
    prop_oneof![
        (name(), fields(), any::<bool>()).prop_map(|(n, f, doc)| {
            let ifaces = if doc { json!(["Document"]) } else { json!([]) };
            json!({"kind": "Type", "type": "Object", "name": n, "fields": f, "interfaces": ifaces})
        }),
        (name(), fields())
            .prop_map(|(n, f)| json!({"kind": "InputObject", "name": n, "fields": f})),
        (name(), prop::collection::vec(name(), 0..3))
            .prop_map(|(n, t)| json!({"kind": "Union", "name": n, "types": t})),
        (name(), prop::collection::vec(name(), 0..3)).prop_map(|(n, v)| {
            let values: Vec<Value> = v
                .into_iter()
                .map(|v| json!({"name": v, "value": 1}))
                .collect();
            json!({"kind": "Enum", "name": n, "values": values})
        }),
    ]
}

fn query() -> impl Strategy<Value = Value> {
    (name(), name(), any::<bool>(), ".{0,12}").prop_map(|(field_name, ty, all, filter)| {
        if all {
            json!({"fieldName": field_name, "filter": filter, "args": [],
                   "type": {"kind": "List", "children": {"type": ty}}})
        } else {
            json!({"fieldName": field_name, "type": ty, "args": [{"name": "id", "type": "ID"}],
                   "constraints": [{"comparator": "eq", "field": "_id",
                                    "value": {"kind": "argumentValue", "argName": "id"}}]})
        }
    })
}

fn spec_text() -> impl Strategy<Value = String> {
    (
        prop::collection::vec(type_def(), 0..6),
        prop::collection::vec(query(), 0..4),
    )
        .prop_map(|(types, queries)| {
            json!({"generation": "gen3", "interfaces": [], "queries": queries, "types": types})
                .to_string()
        })
}

proptest! {
    #[test]
    fn build_never_panics_on_arbitrary_spec_json(text in spec_text()) {
        if let Ok(spec) = parse(&text)
            && let Err(err) = ExecutableSchema::build(&spec)
        {
            prop_assert!(!err.to_string().is_empty(), "every refusal says what failed");
        }
    }
}

/// A field of a specification that builds: a scalar or one of `objects`
/// object types, maybe a list, maybe non-null.
fn valid_field(objects: usize) -> impl Strategy<Value = Value> {
    const SCALARS: [&str; 8] = [
        "String", "Int", "Float", "Boolean", "ID", "Date", "Datetime", "JSON",
    ];
    (
        0..SCALARS.len() + objects,
        any::<bool>(),
        any::<Option<bool>>(),
    )
        .prop_map(|(ty, list, nullable)| {
            let ty = SCALARS
                .get(ty)
                .map_or_else(|| format!("T{}", ty - SCALARS.len()), |s| (*s).to_owned());
            let mut f = if list {
                json!({"kind": "List", "children": {"type": ty}})
            } else {
                json!({"type": ty})
            };
            if let Some(n) = nullable {
                f["isNullable"] = json!(n);
            }
            f
        })
}

/// Named fields `f0…` of `valid_field`s.
fn valid_fields(objects: usize) -> impl Strategy<Value = Vec<Value>> {
    prop::collection::vec(valid_field(objects), 1..5).prop_map(|fields| {
        fields
            .into_iter()
            .enumerate()
            .map(|(i, mut f)| {
                f["fieldName"] = json!(format!("f{i}"));
                f
            })
            .collect()
    })
}

/// Specifications that build: objects `T0…` (fields of any shape that
/// builds, `_id`, maybe implementing `Document`), a union, an enum, an
/// input and a query over them.
fn valid_spec() -> impl Strategy<Value = String> {
    (1..4usize).prop_flat_map(|objects| {
        (
            prop::collection::vec((valid_fields(objects), any::<bool>()), objects),
            prop::collection::vec(any::<bool>(), objects),
            1..4usize,
            prop::collection::vec(valid_field(0), 1..4),
        )
            .prop_map(|(objects, in_union, enum_values, input)| {
                let mut types: Vec<Value> = objects
                    .into_iter()
                    .enumerate()
                    .map(|(i, (mut fields, document))| {
                        fields.push(json!({"fieldName": "_id", "type": "ID"}));
                        let interfaces: &[&str] = if document { &["Document"] } else { &[] };
                        json!({"kind": "Type", "name": format!("T{i}"), "fields": fields,
                               "interfaces": interfaces})
                    })
                    .collect();
                let members: Vec<String> = (0..types.len())
                    .filter(|i| in_union[*i] || *i == 0)
                    .map(|i| format!("T{i}"))
                    .collect();
                let values: Vec<Value> = (0..enum_values)
                    .map(|i| json!({"name": format!("V{i}")}))
                    .collect();
                let input: Vec<Value> = input
                    .into_iter()
                    .enumerate()
                    .map(|(i, mut f)| {
                        f["fieldName"] = json!(format!("i{i}"));
                        f
                    })
                    .collect();
                types.push(json!({"kind": "Union", "name": "U", "types": members}));
                types.push(json!({"kind": "Enum", "name": "E", "values": values}));
                types.push(json!({"kind": "InputObject", "name": "I", "fields": input}));
                let query = json!({"fieldName": "allT0", "filter": "_type == \"t0\"",
                    "type": {"kind": "List", "children": {"type": "T0"}},
                    "args": [{"name": "where", "type": "I"}, {"name": "limit", "type": "Int"}]});
                let document = json!({"kind": "Interface", "name": "Document",
                    "fields": [{"fieldName": "_id", "type": "ID"}]});
                json!({"generation": "gen3", "interfaces": [document], "queries": [query],
                       "types": types})
                .to_string()
            })
    })
}

proptest! {
    #[test]
    fn diff_of_a_schema_with_itself_is_empty(text in valid_spec()) {
        let changes = diff(&build(&text), &build(&text));
        prop_assert!(changes.is_empty(), "{changes:?}");
    }
}

fn build(text: &str) -> ExecutableSchema {
    let spec = parse(text).expect("a valid_spec parses");
    ExecutableSchema::build(&spec).expect("a valid_spec builds")
}

/// What `changes` removes from enums, unions and implemented interfaces,
/// as `(member, type)` pairs, sorted.
fn removed(changes: &SchemaChanges) -> Vec<(String, String)> {
    let mut pairs: Vec<_> = changes
        .breaking
        .iter()
        .filter_map(|change| {
            let text = change.description.strip_suffix('.')?;
            match change.kind {
                BreakingChangeType::ValueRemovedFromEnum => {
                    text.split_once(" was removed from enum type ")
                }
                BreakingChangeType::TypeRemovedFromUnion => {
                    text.split_once(" was removed from union type ")
                }
                BreakingChangeType::ImplementedInterfaceRemoved => text
                    .split_once(" no longer implements interface ")
                    .map(|(ty, iface)| (iface, ty)),
                _ => None,
            }
        })
        .map(|(member, ty)| (member.to_owned(), ty.to_owned()))
        .collect();
    pairs.sort();
    pairs
}

/// What `changes` adds to enums, unions and implemented interfaces, as
/// `(member, type)` pairs, sorted.
fn added(changes: &SchemaChanges) -> Vec<(String, String)> {
    let mut pairs: Vec<_> = changes
        .dangerous
        .iter()
        .filter_map(|change| {
            let text = change.description.strip_suffix('.')?;
            match change.kind {
                DangerousChangeType::ValueAddedToEnum => {
                    text.split_once(" was added to enum type ")
                }
                DangerousChangeType::TypeAddedToUnion => {
                    text.split_once(" was added to union type ")
                }
                DangerousChangeType::ImplementedInterfaceAdded => {
                    text.split_once(" added to interfaces implemented by ")
                }
                _ => None,
            }
        })
        .map(|(member, ty)| (member.to_owned(), ty.to_owned()))
        .collect();
    pairs.sort();
    pairs
}

proptest! {
    #[test]
    fn swapping_the_schemas_mirrors_added_and_removed_members(
        old in valid_spec(),
        new in valid_spec(),
    ) {
        let (old, new) = (build(&old), build(&new));
        let (forward, backward) = (diff(&old, &new), diff(&new, &old));
        prop_assert_eq!(removed(&forward), added(&backward));
        prop_assert_eq!(added(&forward), removed(&backward));
    }
}
