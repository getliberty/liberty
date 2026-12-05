//! Bounded conversion between `serde_json::Value` and `apollo-compiler`
//! `JsonValue`/`JsonMap`.

use apollo_compiler::response::{JsonMap as ApolloJsonMap, JsonValue as ApolloValue};
use liberty_core::GraphqlLimits;
use serde_json::{Map, Number, Value};

use crate::compile::limit::Limit;
use crate::error::CompileError;

/// Recursion depth and node budget for untrusted GraphQL inputs/variables.
#[derive(Debug, Clone, Copy)]
pub(super) struct ValueBudget {
    max_depth: usize,
    max_nodes: usize,
    nodes: usize,
}

impl ValueBudget {
    pub(super) fn new(limits: &GraphqlLimits) -> Self {
        Self {
            max_depth: limits.max_depth,
            max_nodes: limits.max_selections,
            nodes: 0,
        }
    }

    pub(super) fn enter(&mut self, depth: usize) -> Result<(), CompileError> {
        Limit::Depth.check(depth, self.max_depth)?;
        self.nodes += 1;
        Limit::Selections.check(self.nodes, self.max_nodes)
    }
}

/// Converts untrusted request variables into apollo-compiler's `JsonMap`,
/// bounded by `limits`.
pub(in crate::compile) fn serde_map_to_apollo(
    vars: &Map<String, Value>,
    limits: &GraphqlLimits,
) -> Result<ApolloJsonMap, CompileError> {
    let mut budget = ValueBudget::new(limits);
    serde_map_bounded(vars, 0, &mut budget)
}

fn serde_map_bounded(
    vars: &Map<String, Value>,
    depth: usize,
    budget: &mut ValueBudget,
) -> Result<ApolloJsonMap, CompileError> {
    budget.enter(depth)?;
    let mut out = ApolloJsonMap::with_capacity(vars.len());
    for (k, v) in vars {
        out.insert(k.as_str(), serde_to_apollo(v, depth + 1, budget)?);
    }
    Ok(out)
}

fn serde_to_apollo(
    val: &Value,
    depth: usize,
    budget: &mut ValueBudget,
) -> Result<ApolloValue, CompileError> {
    budget.enter(depth)?;
    Ok(match val {
        Value::Null => ApolloValue::Null,
        Value::Bool(b) => ApolloValue::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                ApolloValue::from(i)
            } else if let Some(u) = n.as_u64() {
                ApolloValue::from(u)
            } else if let Some(f) = n.as_f64() {
                ApolloValue::from(f)
            } else {
                ApolloValue::Null
            }
        }
        Value::String(s) => ApolloValue::from(s.as_str()),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(serde_to_apollo(item, depth + 1, budget)?);
            }
            ApolloValue::Array(out)
        }
        Value::Object(map) => ApolloValue::Object(serde_map_bounded(map, depth + 1, budget)?),
    })
}

/// Converts a schema-generated `JsonMap` (introspection) into `serde_json::Map`.
pub(in crate::compile) fn apollo_map_to_serde(map: &ApolloJsonMap) -> Map<String, Value> {
    map.iter()
        .map(|(k, v)| (k.as_str().to_owned(), apollo_to_serde(v)))
        .collect()
}

pub(super) fn apollo_to_serde(val: &ApolloValue) -> Value {
    match val {
        ApolloValue::Null => Value::Null,
        ApolloValue::Bool(b) => Value::Bool(*b),
        ApolloValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Number(i.into())
            } else if let Some(u) = n.as_u64() {
                Value::Number(u.into())
            } else if let Some(f) = n.as_f64().and_then(Number::from_f64) {
                Value::Number(f)
            } else {
                Value::Null
            }
        }
        ApolloValue::String(s) => Value::String(s.as_str().to_owned()),
        ApolloValue::Array(items) => Value::Array(items.iter().map(apollo_to_serde).collect()),
        ApolloValue::Object(map) => Value::Object(apollo_map_to_serde(map)),
    }
}
