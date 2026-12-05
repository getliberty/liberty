//! Zero-copy GraphQL response shaping directly over `&liberty_groq::Value`
//! (`graphql/result-json-roundtrip`): validates the GROQ output in place and
//! streams `{"data": ...}` with borrowed schema field names, avoiding the
//! JSON → `serde_json::Value` → reshaped `serde_json::Value` round-trip.

use std::collections::BTreeMap;

use liberty_groq::{Object as GroqObject, Value as GroqValue};
use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};

use super::shape::{RootEntry, RootPlan, ShapeNode};
use crate::error::CompileError;

static NULL: GroqValue = GroqValue::Null;

/// A validated GraphQL `{"data": ...}` response view ready to serialize
/// straight to JSON bytes without intermediate `serde_json::Value` copies or
/// per-key `String` allocations. `O(values)`.
pub(super) struct ShapedGroqResponse<'a> {
    plan: &'a RootPlan,
    root: Option<&'a GroqObject>,
}

impl<'a> ShapedGroqResponse<'a> {
    pub(super) fn new(
        plan: &'a RootPlan,
        groq_result: Option<&'a GroqValue>,
    ) -> Result<Self, CompileError> {
        let root = if plan.has_concrete {
            let value = groq_result.unwrap_or(&NULL);
            match value {
                GroqValue::Object(obj) => Some(&**obj),
                other => {
                    return Err(CompileError::InvalidResultShape {
                        problem: format!("expected root GROQ object, got {}", other.type_name()),
                    });
                }
            }
        } else {
            None
        };
        for entry in &plan.entries {
            if let RootEntry::Concrete { key, shape } = entry {
                let raw = root.and_then(|obj| obj.get(key.as_str())).unwrap_or(&NULL);
                validate_node(shape, raw)?;
            }
        }
        Ok(Self { plan, root })
    }
}

impl Serialize for ShapedGroqResponse<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut envelope = serializer.serialize_map(Some(1))?;
        envelope.serialize_entry(
            "data",
            &ShapedRoot {
                plan: self.plan,
                root: self.root,
            },
        )?;
        envelope.end()
    }
}

struct ShapedRoot<'a> {
    plan: &'a RootPlan,
    root: Option<&'a GroqObject>,
}

impl Serialize for ShapedRoot<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.plan.entries.len()))?;
        for entry in &self.plan.entries {
            match entry {
                RootEntry::Introspection { key, value } => {
                    map.serialize_entry(key.as_str(), value)?;
                }
                RootEntry::Concrete { key, shape } => {
                    let raw = self
                        .root
                        .and_then(|obj| obj.get(key.as_str()))
                        .unwrap_or(&NULL);
                    map.serialize_entry(key.as_str(), &ShapedNode { shape, value: raw })?;
                }
            }
        }
        map.end()
    }
}

struct ShapedNode<'a> {
    shape: &'a ShapeNode,
    value: &'a GroqValue,
}

impl Serialize for ShapedNode<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.shape {
            ShapeNode::Leaf => self.value.serialize(serializer),
            ShapeNode::List { non_null, item } => match self.value {
                GroqValue::Null if *non_null => serializer.serialize_seq(Some(0))?.end(),
                GroqValue::Null => serializer.serialize_unit(),
                GroqValue::Array(items) => {
                    let mut seq = serializer.serialize_seq(Some(items.len()))?;
                    for el in items.iter() {
                        seq.serialize_element(&ShapedNode {
                            shape: item,
                            value: el,
                        })?;
                    }
                    seq.end()
                }
                other => Err(serde::ser::Error::custom(format!(
                    "expected array, got {}",
                    other.type_name()
                ))),
            },
            ShapeNode::Object { fields } => serialize_object(fields, self.value, serializer),
            ShapeNode::Abstract { members } => match unpack_abstract(members, self.value) {
                Ok(None) => serializer.serialize_unit(),
                Ok(Some((fields, payload))) => serialize_object(fields, payload, serializer),
                Err(err) => Err(serde::ser::Error::custom(err.to_string())),
            },
        }
    }
}

fn serialize_object<S: Serializer>(
    fields: &[(String, ShapeNode)],
    value: &GroqValue,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match value {
        GroqValue::Null => serializer.serialize_unit(),
        GroqValue::Object(obj) => {
            let mut map = serializer.serialize_map(Some(fields.len()))?;
            for (key, child_shape) in fields {
                let raw = obj.get(key.as_str()).unwrap_or(&NULL);
                map.serialize_entry(
                    key.as_str(),
                    &ShapedNode {
                        shape: child_shape,
                        value: raw,
                    },
                )?;
            }
            map.end()
        }
        other => Err(serde::ser::Error::custom(format!(
            "expected object, got {}",
            other.type_name()
        ))),
    }
}

fn validate_node(shape: &ShapeNode, value: &GroqValue) -> Result<(), CompileError> {
    match shape {
        ShapeNode::Leaf => Ok(()),
        ShapeNode::List { item, .. } => match value {
            GroqValue::Null => Ok(()),
            GroqValue::Array(items) => {
                for el in items.iter() {
                    validate_node(item, el)?;
                }
                Ok(())
            }
            other => Err(CompileError::InvalidResultShape {
                problem: format!("expected array, got {}", other.type_name()),
            }),
        },
        ShapeNode::Object { fields } => validate_object(fields, value),
        ShapeNode::Abstract { members } => match unpack_abstract(members, value)? {
            None => Ok(()),
            Some((fields, payload)) => validate_object(fields, payload),
        },
    }
}

fn validate_object(fields: &[(String, ShapeNode)], value: &GroqValue) -> Result<(), CompileError> {
    match value {
        GroqValue::Null => Ok(()),
        GroqValue::Object(obj) => {
            for (key, child_shape) in fields {
                let raw = obj.get(key.as_str()).unwrap_or(&NULL);
                validate_node(child_shape, raw)?;
            }
            Ok(())
        }
        other => Err(CompileError::InvalidResultShape {
            problem: format!("expected object, got {}", other.type_name()),
        }),
    }
}

type FieldSpec = (String, ShapeNode);

fn unpack_abstract<'a>(
    members: &'a BTreeMap<String, Vec<FieldSpec>>,
    value: &'a GroqValue,
) -> Result<Option<(&'a [FieldSpec], &'a GroqValue)>, CompileError> {
    match value {
        GroqValue::Null => Ok(None),
        GroqValue::Array(items) => {
            let [GroqValue::String(type_name), payload] = &**items else {
                return Err(CompileError::InvalidResultShape {
                    problem: "expected `[typeName, object]` pair for abstract type".to_owned(),
                });
            };
            let fields = members.get(type_name.as_ref()).ok_or_else(|| {
                CompileError::InvalidResultShape {
                    problem: format!("unexpected concrete type `{type_name}` for abstract shape"),
                }
            })?;
            Ok(Some((fields.as_slice(), payload)))
        }
        other => Err(CompileError::InvalidResultShape {
            problem: format!(
                "expected tagged pair for abstract type, got {}",
                other.type_name()
            ),
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use liberty_groq::Value as GroqValue;
    use serde_json::json;

    use super::ShapedGroqResponse;
    use crate::compile::shape::{RootPlan, ShapeNode};
    use crate::error::CompileError;

    fn plan_with_shapes() -> RootPlan {
        let mut plan = RootPlan::new();
        plan.push_introspection("__typename".to_owned(), json!("RootQuery"));
        let mut members = BTreeMap::new();
        members.insert(
            "Post".to_owned(),
            vec![
                ("_id".to_owned(), ShapeNode::Leaf),
                ("title".to_owned(), ShapeNode::Leaf),
            ],
        );
        plan.push_concrete(
            "posts".to_owned(),
            ShapeNode::List {
                non_null: true,
                item: Box::new(ShapeNode::Object {
                    fields: vec![
                        ("title".to_owned(), ShapeNode::Leaf),
                        ("missing".to_owned(), ShapeNode::Leaf),
                        (
                            "tags".to_owned(),
                            ShapeNode::List {
                                non_null: true,
                                item: Box::new(ShapeNode::Leaf),
                            },
                        ),
                        (
                            "nullableList".to_owned(),
                            ShapeNode::List {
                                non_null: false,
                                item: Box::new(ShapeNode::Leaf),
                            },
                        ),
                        ("node".to_owned(), ShapeNode::Abstract { members }),
                    ],
                }),
            },
        );
        plan
    }

    #[test]
    fn direct_groq_serialization_matches_serde_json_shaping_byte_for_byte() {
        let plan = plan_with_shapes();
        let raw_json = json!({
            "posts": [
                {
                    "extra": "dropped",
                    "title": "Hello",
                    "tags": null,
                    "nullableList": null,
                    "node": ["Post", {"title": "Nested", "_id": "p1", "ignored": 1}]
                },
                null
            ]
        });
        let groq_val = GroqValue::from(&raw_json);

        let via_old = json!({ "data": plan.shape(raw_json).unwrap() });
        let old_bytes = serde_json::to_string(&via_old).unwrap();

        let direct = ShapedGroqResponse::new(&plan, Some(&groq_val)).unwrap();
        let new_bytes = serde_json::to_string(&direct).unwrap();

        assert_eq!(new_bytes, old_bytes);
    }

    #[test]
    fn direct_groq_validation_rejects_mismatched_shapes() {
        let plan = plan_with_shapes();
        let bad_root = GroqValue::from(&json!([1, 2]));
        assert!(matches!(
            ShapedGroqResponse::new(&plan, Some(&bad_root)),
            Err(CompileError::InvalidResultShape { .. })
        ));
        let bad_abstract = GroqValue::from(&json!({
            "posts": [{"title": "x", "node": ["UnknownType", {"_id": "1"}]}]
        }));
        assert!(matches!(
            ShapedGroqResponse::new(&plan, Some(&bad_abstract)),
            Err(CompileError::InvalidResultShape { .. })
        ));
    }
}
