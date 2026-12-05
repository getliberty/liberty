//! Result shaping: turns raw GROQ output + precomputed introspection values
//! into the exact GraphQL `data` JSON object in response-key order.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::error::CompileError;

/// Plan describing how to assemble the GraphQL root `data` object.
#[derive(Debug, Clone)]
pub(super) struct RootPlan {
    pub(super) entries: Vec<RootEntry>,
    pub(super) has_concrete: bool,
}

#[derive(Debug, Clone)]
pub(super) enum RootEntry {
    Introspection { key: String, value: Value },
    Concrete { key: String, shape: ShapeNode },
}

/// Expected GraphQL shape of a projected GROQ value.
#[derive(Debug, Clone)]
pub(super) enum ShapeNode {
    /// Scalar, enum, or raw JSON alias: passed through directly.
    Leaf,
    /// GraphQL list (`non_null` maps `null` to `[]`).
    List {
        non_null: bool,
        item: Box<ShapeNode>,
    },
    /// Concrete GraphQL object with ordered response keys.
    Object { fields: Vec<(String, ShapeNode)> },
    /// Abstract GraphQL type (interface or union): GROQ emits a collision-free
    /// `[type_name, object]` pair so shaping dispatches directly to the exact
    /// concrete member's field list in O(log M).
    Abstract {
        members: BTreeMap<String, Vec<(String, ShapeNode)>>,
    },
}

impl RootPlan {
    pub(super) fn new() -> Self {
        Self {
            entries: Vec::new(),
            has_concrete: false,
        }
    }

    pub(super) fn push_introspection(&mut self, key: String, value: Value) {
        self.entries.push(RootEntry::Introspection { key, value });
    }

    pub(super) fn push_concrete(&mut self, key: String, shape: ShapeNode) {
        self.has_concrete = true;
        self.entries.push(RootEntry::Concrete { key, shape });
    }

    pub(super) fn shape(&self, groq_result: Value) -> Result<Value, CompileError> {
        let mut raw_map = if self.has_concrete {
            match groq_result {
                Value::Object(map) => map,
                other => {
                    return Err(CompileError::InvalidResultShape {
                        problem: format!("expected root GROQ object, got {}", kind_of(&other)),
                    });
                }
            }
        } else {
            Map::new()
        };
        let mut data = Map::with_capacity(self.entries.len());
        for entry in &self.entries {
            match entry {
                RootEntry::Introspection { key, value } => {
                    data.insert(key.clone(), value.clone());
                }
                RootEntry::Concrete { key, shape } => {
                    let raw = raw_map.remove(key).unwrap_or(Value::Null);
                    let shaped = shape_value(shape, raw)?;
                    data.insert(key.clone(), shaped);
                }
            }
        }
        Ok(Value::Object(data))
    }
}

fn shape_value(shape: &ShapeNode, value: Value) -> Result<Value, CompileError> {
    match shape {
        ShapeNode::Leaf => Ok(value),
        ShapeNode::List { non_null, item } => shape_list(*non_null, item, value),
        ShapeNode::Object { fields } => shape_object(fields, value),
        ShapeNode::Abstract { members } => shape_abstract(members, value),
    }
}

fn shape_list(non_null: bool, item: &ShapeNode, value: Value) -> Result<Value, CompileError> {
    match value {
        Value::Null => Ok(if non_null {
            Value::Array(Vec::new())
        } else {
            Value::Null
        }),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for el in items {
                out.push(shape_value(item, el)?);
            }
            Ok(Value::Array(out))
        }
        other => Err(CompileError::InvalidResultShape {
            problem: format!("expected array, got {}", kind_of(&other)),
        }),
    }
}

fn shape_object(fields: &[(String, ShapeNode)], value: Value) -> Result<Value, CompileError> {
    match value {
        Value::Null => Ok(Value::Null),
        Value::Object(mut raw) => {
            let mut out = Map::with_capacity(fields.len());
            for (key, child_shape) in fields {
                let raw_field = raw.remove(key).unwrap_or(Value::Null);
                out.insert(key.clone(), shape_value(child_shape, raw_field)?);
            }
            Ok(Value::Object(out))
        }
        other => Err(CompileError::InvalidResultShape {
            problem: format!("expected object, got {}", kind_of(&other)),
        }),
    }
}

fn shape_abstract(
    members: &BTreeMap<String, Vec<(String, ShapeNode)>>,
    value: Value,
) -> Result<Value, CompileError> {
    match value {
        Value::Null => Ok(Value::Null),
        Value::Array(items) => {
            let mut iter = items.into_iter();
            let (Some(Value::String(type_name)), Some(payload), None) =
                (iter.next(), iter.next(), iter.next())
            else {
                return Err(CompileError::InvalidResultShape {
                    problem: "expected `[typeName, object]` pair for abstract type".to_owned(),
                });
            };
            let fields =
                members
                    .get(&type_name)
                    .ok_or_else(|| CompileError::InvalidResultShape {
                        problem: format!(
                            "unexpected concrete type `{type_name}` for abstract shape"
                        ),
                    })?;
            shape_object(fields, payload)
        }
        other => Err(CompileError::InvalidResultShape {
            problem: format!(
                "expected tagged pair for abstract type, got {}",
                kind_of(&other)
            ),
        }),
    }
}

fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}
