//! Generate the console's `OpenAPI` 3.1 contract from the management catalog
//! and the console's envelopes (`liberty_api::console_write_subschemas`).
//! Schemas share a document-wide registry of components named by command
//! area (or `Console`, for the envelopes) and type, independent of the order
//! of the catalog. A read posts its input and answers `{result}`; a write
//! posts `{input, dryRun?, confirm?}` (`confirm` for destructive commands
//! only), answers `{result}` or `{plan}`, and documents its 409 bodies.

use std::collections::BTreeSet;

use anyhow::{Context as _, ensure};
use camino::Utf8PathBuf;
use heck::{ToLowerCamelCase as _, ToUpperCamelCase as _};
use liberty_api::ConsoleWriteSchemas;
use liberty_manage::{CatalogEntry, Effect, FrontEnd, catalog};
use schemars::generate::SchemaSettings;
use schemars::transform::{RecursiveTransform, Transform as _};
use schemars::{Schema, SchemaGenerator};
use serde_json::{Map, Value, json};

/// Arguments of `cargo xtask console-schema`.
#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// `OpenAPI` JSON file. Relative paths start at the current working directory.
    #[arg(long)]
    output: Utf8PathBuf,
    /// Fail if the file is missing or out of date, without modifying it.
    #[arg(long)]
    check: bool,
}

pub(crate) fn run(Args { output, check }: Args) -> anyhow::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(&document()?)?;
    bytes.push(b'\n');
    if check {
        let actual = std::fs::read(&output).with_context(|| format!("reading {output}"))?;
        ensure!(
            bytes == actual,
            "{output} is stale. Regenerate with `cargo xtask console-schema --output {output}`"
        );
        return Ok(());
    }
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("creating {parent}"))?;
    }
    crate::fs::replace_file(&output, &bytes)
}

fn document() -> anyhow::Result<Value> {
    let mut schemas = Map::new();
    let mut paths = Map::new();
    let mut ids = BTreeSet::new();
    let envelopes = envelopes(&mut schemas)?;
    for entry in catalog()
        .iter()
        .filter(|e| e.exposure().offers(FrontEnd::Console))
    {
        let name = entry.name();
        ensure!(
            entry.is_console_read() || entry.is_console_write(),
            "{name} must be implemented before console exposure"
        );
        let id = name.as_str().to_lower_camel_case();
        ensure!(
            ids.insert(id.clone()),
            "duplicate console operation id {id}"
        );
        let roots = register(name.as_str(), &mut schemas, |inputs, outputs| {
            entry.subschemas(inputs, outputs)
        })?;
        paths.insert(
            liberty_api::console_command_path(name),
            operation(entry, &id, roots, &envelopes)?,
        );
    }
    ensure!(!paths.is_empty(), "the console catalog is empty");
    Ok(json!({
        "openapi": "3.1.0",
        "info": {"title": "Liberty Console", "version": "1", "x-liberty-version": env!("CARGO_PKG_VERSION")},
        "paths": paths,
        "components": {"schemas": schemas}
    }))
}

/// The console's envelopes, registered once under `Console`. The request
/// and `{result}` wrappers are templates each operation copies with its own
/// input and result, so they leave the component registry.
struct Envelopes {
    request: Value,
    applied: Value,
    planned: Schema,
    confirmation: Schema,
    refusal: Schema,
}

fn envelopes(schemas: &mut Map<String, Value>) -> anyhow::Result<Envelopes> {
    let ConsoleWriteSchemas {
        request,
        applied,
        planned,
        confirmation,
        refusal,
    } = register("console", schemas, liberty_api::console_write_subschemas)?;
    let mut template = |schema: &Schema| -> anyhow::Result<Value> {
        let key = schema
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|r| r.strip_prefix("#/components/schemas/"))
            .context("a console envelope is a named type")?;
        schemas
            .remove(key)
            .with_context(|| format!("component {key}"))
    };
    Ok(Envelopes {
        request: template(&request)?,
        applied: template(&applied)?,
        planned,
        confirmation,
        refusal,
    })
}

/// The root schemas a registration answers, to qualify like its definitions.
trait Roots {
    fn roots(&mut self) -> Vec<&mut Schema>;
}

impl Roots for (Schema, Schema) {
    fn roots(&mut self) -> Vec<&mut Schema> {
        vec![&mut self.0, &mut self.1]
    }
}

impl Roots for ConsoleWriteSchemas {
    fn roots(&mut self) -> Vec<&mut Schema> {
        let Self {
            request,
            applied,
            planned,
            confirmation,
            refusal,
        } = self;
        vec![request, applied, planned, confirmation, refusal]
    }
}

/// Generate in a private namespace per area (`name`'s text before the dot)
/// so inserting another command can never renumber its types. Prefix local
/// references even in nested definitions. A domain can share a type across
/// commands only if it agrees.
fn register<R: Roots>(
    name: impl AsRef<str>,
    schemas: &mut Map<String, Value>,
    subschemas: impl FnOnce(&mut SchemaGenerator, &mut SchemaGenerator) -> R,
) -> anyhow::Result<R> {
    let name = name.as_ref();
    let area = name.split_once('.').map_or(name, |(area, _)| area);
    let domain = area.to_upper_camel_case();
    let prefix = format!("#/components/schemas/{domain}");
    let mut qualify = RecursiveTransform(move |schema: &mut Schema| {
        if let Some(Value::String(reference)) = schema.get_mut("$ref")
            && let Some(local) = reference.strip_prefix("#/$defs/")
        {
            *reference = format!("{prefix}{local}");
        }
    });
    let settings = SchemaSettings::draft2020_12().with_transform(qualify.clone());
    let mut inputs = settings.clone().for_deserialize().into_generator();
    let mut outputs = settings.for_serialize().into_generator();
    let mut registered = subschemas(&mut inputs, &mut outputs);
    for root in registered.roots() {
        qualify.transform(root);
    }
    for mut generator in [inputs, outputs] {
        for (definition, value) in generator.take_definitions(true) {
            let key = format!("{domain}{definition}");
            if let Some(existing) = schemas.get(&key) {
                ensure!(existing == &value, "{name} conflicts with component {key}");
            } else {
                schemas.insert(key, value);
            }
        }
    }
    Ok(registered)
}

/// `template` with its property `field` set to `schema`.
fn wrap(template: &Value, field: &str, schema: Schema) -> Value {
    let mut wrapped = template.clone();
    wrapped["properties"][field] = schema.to_value();
    wrapped
}

fn described(description: &str, schema: &Value) -> Value {
    json!({
        "description": description,
        "content": {"application/json": {"schema": schema}}
    })
}

fn operation(
    entry: &CatalogEntry,
    id: &str,
    (input, result): (Schema, Schema),
    envelopes: &Envelopes,
) -> anyhow::Result<Value> {
    let applied = wrap(&envelopes.applied, "result", result);
    let (request, success, conflict) = match entry.effect() {
        Effect::Read => (input.to_value(), applied, None),
        effect => {
            let mut request = wrap(&envelopes.request, "input", input);
            let conflict = if effect == Effect::Destructive {
                json!({"oneOf": [envelopes.confirmation, envelopes.refusal]})
            } else {
                let properties = request["properties"].as_object_mut();
                properties
                    .context("the write envelope has properties")?
                    .remove("confirm");
                envelopes.refusal.clone().to_value()
            };
            let success = json!({"oneOf": [applied, envelopes.planned]});
            (request, success, Some(conflict))
        }
    };
    let description = match conflict {
        None => "Command result",
        Some(_) => "Command result, or the plan of a dry run",
    };
    let mut responses = json!({"200": described(description, &success)});
    if let Some(conflict) = conflict {
        let description = "Confirm the deletion, or resolve the conflict";
        responses["409"] = described(description, &conflict);
    }
    Ok(json!({"post": {
        "operationId": id,
        "x-liberty-command": entry.name(),
        "x-liberty-effect": entry.effect(),
        "requestBody": {
            "required": true,
            "content": {"application/json": {"schema": request}}
        },
        "responses": responses
    }}))
}

#[cfg(test)]
mod tests;
