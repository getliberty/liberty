//! A tool's input and output schema, composed from its catalog row's
//! schemars schemas. The command's own schema is never rewritten: the input
//! gains one property (`dry_run`, on writes), the output is wrapped in the
//! reply envelope (`reply.rs`).

use liberty_manage::{AuditEvent, CatalogEntry, Effect};
use rmcp::model::JsonObject;
use serde_json::{Map, Value, json};

use crate::error::Error;

/// The adapter's own input property: run a write as a dry run.
pub(crate) const DRY_RUN: &str = "dry_run";

/// The input schema of `entry`'s tool.
pub(crate) fn input_schema(entry: &CatalogEntry) -> Result<JsonObject, Error> {
    let mut root = object_of(entry, entry.input_schema().to_value())?;
    if root.get("type") != Some(&json!("object")) {
        return Err(Error::Schema {
            command: entry.name(),
            problem: "input is not an object",
        });
    }
    // An input without fields has no `properties`; an empty one means the same.
    let properties = root
        .entry("properties")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or(Error::Schema {
            command: entry.name(),
            problem: "input `properties` is not an object",
        })?;
    if properties.contains_key(DRY_RUN) {
        return Err(Error::Schema {
            command: entry.name(),
            problem: "input has its own `dry_run` field",
        });
    }
    if entry.effect() != Effect::Read {
        properties.insert(
            DRY_RUN.to_owned(),
            json!({
                "type": "boolean",
                "default": false,
                "description": "Validate and authorize only; answer the change it would make and make none.",
            }),
        );
    }
    Ok(root)
}

/// The output schema of `entry`'s tool: the envelope `{outcome, result}`
/// (applied) or `{outcome, plan}` (a dry run of a write; the plan is an
/// [`AuditEvent`]). Each schema's `$defs` move to the root, where its
/// `#/$defs/…` references resolve.
pub(crate) fn output_schema(entry: &CatalogEntry) -> Result<JsonObject, Error> {
    let mut defs = Map::new();
    let result = lifted(entry, entry.output_schema().to_value(), &mut defs)?;
    let applied = json!({
        "type": "object",
        "properties": {"outcome": {"const": "applied"}, "result": result},
        "required": ["outcome", "result"],
        "additionalProperties": false,
    });
    let mut branches = vec![applied];
    if entry.effect() != Effect::Read {
        let mut plan = lifted(
            entry,
            schemars::schema_for!(AuditEvent).to_value(),
            &mut defs,
        )?;
        plan.insert(
            "description".to_owned(),
            json!("The audit row the change would write."),
        );
        branches.push(json!({
            "type": "object",
            "properties": {"outcome": {"const": "would_apply"}, "plan": plan},
            "required": ["outcome", "plan"],
            "additionalProperties": false,
        }));
    }
    let mut root = Map::new();
    root.insert("type".to_owned(), json!("object"));
    root.insert("oneOf".to_owned(), Value::Array(branches));
    if !defs.is_empty() {
        root.insert("$defs".to_owned(), Value::Object(defs));
    }
    Ok(root)
}

/// `schema` without `$schema`, its `$defs` moved into `defs`. Two schemas
/// may share a definition only when it is the same.
fn lifted(
    entry: &CatalogEntry,
    schema: Value,
    defs: &mut Map<String, Value>,
) -> Result<JsonObject, Error> {
    let mut schema = object_of(entry, schema)?;
    schema.remove("$schema");
    if let Some(Value::Object(own)) = schema.remove("$defs") {
        for (name, def) in own {
            match defs.get(&name) {
                Some(existing) if *existing != def => {
                    return Err(Error::Schema {
                        command: entry.name(),
                        problem: "its output and the audit plan define one `$defs` name differently",
                    });
                }
                _ => {
                    defs.insert(name, def);
                }
            }
        }
    }
    Ok(schema)
}

fn object_of(entry: &CatalogEntry, schema: Value) -> Result<JsonObject, Error> {
    match schema {
        Value::Object(object) => Ok(object),
        _ => Err(Error::Schema {
            command: entry.name(),
            problem: "schema is not an object",
        }),
    }
}
