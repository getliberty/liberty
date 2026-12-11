//! The command catalog: names, schemas, authorization levels, exposure and
//! per-family facts; which front ends offer which commands (`exposure`).

mod content_validation;
mod exposure;
mod validation;

use std::collections::HashSet;

use liberty_core::{DatasetScope, EmailAddress, KeyColumnBounds, ManagementLimits};
use liberty_manage::{
    CatalogEntry, Command as _, FrontEnd, Requirement, ResourceLevel, Target, TargetLevel, catalog,
    cors, datasets,
};

pub(crate) fn entry(name: &str) -> &'static CatalogEntry {
    catalog()
        .iter()
        .find(|entry| entry.name().as_str() == name)
        .unwrap_or_else(|| panic!("{name} is not in the catalog"))
}

#[test]
fn input_names_its_target_and_refuses_unknown_fields() {
    let create: datasets::Create =
        serde_json::from_str(r#"{"project": "p1", "dataset": "production"}"#).unwrap();
    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "production".parse().unwrap(),
    };
    assert_eq!(create.target(), Target::Dataset(scope));
    assert!(serde_json::from_str::<cors::List>(r#"{"project": "p1", "extra": 1}"#).is_err());
    assert!(serde_json::from_str::<cors::List>(r#"{"project": "not a project"}"#).is_err());
}

#[test]
fn input_schemas_carry_the_id_formats() {
    let schema = serde_json::to_value(entry("cors.delete").input_schema()).unwrap();
    assert_eq!(schema["properties"]["project"]["pattern"], "^[a-z0-9]+$");
    assert_eq!(schema["properties"]["project"]["maxLength"], 32);
    assert_eq!(schema["properties"]["id"]["type"], "integer");
    assert_eq!(schema["properties"]["id"]["minimum"], 1);
}

/// The schema of `field` in `command`'s input, its `Option` unwrapped.
fn field_schema(command: &str, field: &str) -> serde_json::Value {
    let schema = serde_json::to_value(entry(command).input_schema()).unwrap();
    let field = &schema["properties"][field];
    field["anyOf"]
        .as_array()
        .and_then(|any| any.iter().find(|s| s["type"] != "null"))
        .unwrap_or(field)
        .clone()
}

fn enum_values(def: &serde_json::Value) -> Vec<&str> {
    if let Some(arr) = def["enum"].as_array() {
        return arr.iter().filter_map(serde_json::Value::as_str).collect();
    }
    def["oneOf"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v["const"].as_str())
        .collect()
}

#[test]
fn input_schemas_carry_the_validation_rules() {
    let origin = field_schema("cors.add", "origin");
    assert_eq!(
        origin["pattern"],
        "^(?:\\*|file:///\\*|null|[A-Za-z][A-Za-z0-9+.-]*://[^/?#@\\s]+/?)$"
    );
    assert_eq!(origin["maxLength"], KeyColumnBounds::MAX_CORS_ORIGIN_BYTES);
    let email = field_schema("invite.create", "email");
    assert_eq!(email["maxLength"], EmailAddress::MAX_BYTES);
    assert_eq!(email["minLength"], 1);
    assert!(email["pattern"].is_string());
    for command in ["hook.create", "hook.update"] {
        let version = field_schema(command, "api_version");
        assert_eq!(version["pattern"], "^v(?:1|X|[0-9]{4}-[0-9]{2}-[0-9]{2})$");
        let url = field_schema(command, "url");
        assert_eq!(
            url["pattern"],
            "^(?:[Hh][Tt][Tt][Pp]|[Hh][Tt][Tt][Pp][Ss])://[^/?#\\s]"
        );
        let dataset = field_schema(command, "dataset");
        assert!(dataset["pattern"].as_str().unwrap().starts_with("^(?:\\*|"));
        let name = field_schema(command, "name");
        assert_eq!(name["maxLength"], ManagementLimits::MAX_WEBHOOK_NAME_CHARS);
        let description = field_schema(command, "description");
        assert_eq!(
            description["maxLength"],
            ManagementLimits::MAX_WEBHOOK_DESCRIPTION_CHARS
        );
    }
    let schema = serde_json::to_value(entry("hook.create").input_schema()).unwrap();
    let defs = &schema["$defs"];
    assert_eq!(
        defs["Header"]["properties"]["name"]["pattern"],
        "^[A-Za-z0-9-]+$"
    );
    assert_eq!(defs["Rule"]["properties"]["on"]["minItems"], 1);
    assert_eq!(
        enum_values(&defs["Operation"]),
        ["create", "update", "delete"]
    );
    assert_eq!(
        enum_values(&defs["HttpMethod"]),
        ["POST", "PUT", "PATCH", "DELETE", "GET"]
    );
    let label = field_schema("token.create", "label");
    assert_eq!(label["minLength"], 1);
    assert_eq!(label["maxLength"], ManagementLimits::MAX_ROBOT_LABEL_CHARS);
    let query = field_schema("groq.explain", "query");
    assert_eq!(query["minLength"], 1);
}

#[test]
fn catalog_names_are_unique_and_dotted() {
    let mut seen = HashSet::new();
    for entry in catalog() {
        let name = entry.name().as_str();
        assert!(seen.insert(name), "{name} is in the catalog twice");
        let parts: Vec<&str> = name.split('.').collect();
        let word = |part: &str| {
            !part.is_empty()
                && !part.starts_with('_')
                && part.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        };
        assert!(
            parts.len() >= 2 && parts.iter().all(|part| word(part)),
            "{name} is not `<area>.<verb>` (or `<area>.<subarea>.<verb>`) in snake_case"
        );
    }
}

#[test]
fn every_catalog_entry_has_schemas() {
    for entry in catalog() {
        let input = entry.input_schema();
        assert_eq!(
            input.get("type").and_then(|t| t.as_str()),
            Some("object"),
            "{}: the input of a command is a JSON object",
            entry.name()
        );
        assert!(
            input.get("additionalProperties") == Some(&serde_json::Value::Bool(false)),
            "{}: the input schema must refuse unknown fields",
            entry.name()
        );
        entry.output_schema();
    }
}

#[test]
fn sanity_cli_commands_are_unique() {
    let mut seen = HashSet::new();
    for entry in catalog() {
        if let Some(command) = entry.exposure().sanity_cli() {
            assert!(
                seen.insert(command),
                "`sanity {command}` maps to two entries"
            );
        }
    }
}

#[test]
fn an_entry_takes_its_own_api_version_else_the_family_version() {
    let segment = |name: &str| entry(name).api_version().map(|v| v.to_string());
    assert_eq!(segment("project.create").as_deref(), Some("v2025-05-14"));
    assert_eq!(segment("project.list").as_deref(), Some("v2025-09-22"));
}

/// Commands whose grant is deliberately at another level than their target;
/// each needs a reason.
/// - `member.add`: the local operator, who holds every grant, adds an
///   account to the project it names (`liberty member add`).
/// - `org_member.add`: the same for the organization it names
///   (`liberty org add`).
const LEVEL_EXCEPTIONS: &[&str] = &["member.add", "org_member.add"];

#[test]
fn requirement_levels_match_target_levels() {
    for entry in catalog() {
        if LEVEL_EXCEPTIONS.contains(&entry.name().as_str()) {
            continue;
        }
        let target = entry.target_level();
        let fits = match entry.requires() {
            Requirement::ContentRead | Requirement::ContentWrite(_) => {
                target == TargetLevel::Dataset
            }
            Requirement::ProjectPermission(_) => {
                matches!(target, TargetLevel::Project | TargetLevel::Dataset)
            }
            Requirement::Grant(permission) => match permission.resource.level() {
                ResourceLevel::Organization => target == TargetLevel::Organization,
                ResourceLevel::Project => {
                    matches!(target, TargetLevel::Project | TargetLevel::Dataset)
                }
            },
            Requirement::FilterByGrant(_)
            | Requirement::InstanceAdmin(_)
            | Requirement::Holder
            | Requirement::LocalOperator => target == TargetLevel::Instance,
        };
        assert!(
            fits,
            "{}: requires {:?} but targets {target:?}",
            entry.name(),
            entry.requires()
        );
    }
}

/// Console admission alone never authorizes an instance operation. Only
/// the caller's own standing and grant-filtered discovery are exceptions.
#[test]
fn audit_keys_and_networks_are_never_changed_over_mcp() {
    for name in [
        "audit.prune",
        "hook.allow_network",
        "hook.remove_network",
        "hook.list_networks",
        "key.init",
        "key.rotate",
        "key.rewrap",
        "key.retire",
    ] {
        let exposure = entry(name).exposure();
        assert!(exposure.offers(FrontEnd::Cli), "{name}");
        assert!(
            !exposure.offers(FrontEnd::Mcp),
            "{name}: a stolen token could use it"
        );
    }
}

#[test]
fn alias_listing_requires_the_same_project_grant_as_dataset_listing() {
    assert_eq!(entry("alias.list").target_level(), TargetLevel::Project);
    assert_eq!(
        entry("alias.list").requires(),
        entry("dataset.list").requires()
    );
}

fn schema_is_unconstrained_string(prop: &serde_json::Value) -> bool {
    use serde_json::{Value, json};
    if let Some(any_of) = prop.get("anyOf").and_then(Value::as_array) {
        return any_of
            .iter()
            .filter(|sub| sub.get("type") != Some(&json!("null")))
            .any(schema_is_unconstrained_string);
    }
    if prop.get("type") == Some(&json!("array")) {
        return prop
            .get("items")
            .is_some_and(schema_is_unconstrained_string);
    }
    prop.get("type") == Some(&json!("string"))
        && prop.get("pattern").is_none()
        && prop.get("format").is_none()
        && prop.get("enum").is_none()
        && prop.get("const").is_none()
        && prop.get("maxLength").is_none()
}
