//! The tool list is the catalog's MCP rows: names, schemas, annotations.

mod discovery;

use std::collections::HashSet;

use liberty_manage::{Effect, FrontEnd, catalog};
use rmcp::model::Tool;
use serde_json::Value;

use crate::support::{Client, FakeGateway, connect};

async fn listed() -> Vec<Tool> {
    let client = connect(FakeGateway::ok(), Client::default()).await;
    client.list_all_tools().await.expect("tools/list")
}

#[tokio::test]
async fn tool_list_equals_catalog_entries_exposed_to_mcp() {
    let names: Vec<String> = listed()
        .await
        .iter()
        .map(|tool| tool.name.to_string())
        .collect();
    let expected: Vec<String> = catalog()
        .iter()
        .filter(|entry| entry.exposure().offers(FrontEnd::Mcp))
        .map(|entry| entry.name().as_str().replace('.', "_"))
        .collect();
    assert_eq!(names, expected);
}

#[tokio::test]
async fn tool_names_are_injective_and_portable() {
    let tools = listed().await;
    let unique: HashSet<&str> = tools.iter().map(|tool| tool.name.as_ref()).collect();
    assert_eq!(unique.len(), tools.len());
    for tool in &tools {
        let name = tool.name.as_ref();
        assert!(
            (1..=64).contains(&name.len())
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
            "{name} is not portable"
        );
    }
}

#[tokio::test]
async fn tool_input_schema_is_command_schema_plus_dry_run_on_writes() {
    let tools = listed().await;
    for (tool, entry) in tools.iter().zip(
        catalog()
            .iter()
            .filter(|e| e.exposure().offers(FrontEnd::Mcp)),
    ) {
        let mut command = entry.input_schema().to_value();
        let schema = Value::Object((*tool.input_schema).clone());
        let properties = schema["properties"].as_object().expect("properties");
        assert!(
            !properties.contains_key("confirm"),
            "{} offers confirm",
            tool.name
        );
        assert_eq!(
            schema["additionalProperties"],
            Value::Bool(false),
            "{} is open",
            tool.name
        );
        let mut ours = schema.clone();
        let dry_run = ours["properties"]
            .as_object_mut()
            .expect("properties")
            .remove("dry_run");
        assert_eq!(
            dry_run.is_some(),
            entry.effect() != Effect::Read,
            "{}",
            tool.name
        );
        command
            .as_object_mut()
            .expect("object")
            .entry("properties")
            .or_insert_with(|| serde_json::json!({}));
        assert_eq!(ours, command, "{} rewrote the command schema", tool.name);
    }
}

#[tokio::test]
async fn tool_output_schema_is_the_envelope_of_the_command_output() {
    for tool in listed().await {
        let schema = tool.output_schema.expect("output schema");
        let branches = schema["oneOf"].as_array().expect("oneOf");
        assert_eq!(branches[0]["properties"]["outcome"]["const"], "applied");
        let writes = tool.annotations.as_ref().and_then(|a| a.read_only_hint) == Some(false);
        assert_eq!(branches.len(), if writes { 2 } else { 1 }, "{}", tool.name);
    }
}

#[tokio::test]
async fn dry_run_plan_is_typed_as_the_audit_event() {
    let plan_fields = [
        "actor",
        "front_end",
        "request_id",
        "organization",
        "project",
        "command",
        "target",
        "outcome",
        "change",
    ];
    let writes = listed()
        .await
        .into_iter()
        .filter(|tool| tool.annotations.as_ref().and_then(|a| a.read_only_hint) == Some(false));
    for tool in writes {
        let schema = tool.output_schema.expect("output schema");
        let plan = &schema["oneOf"][1]["properties"]["plan"];
        let properties = plan["properties"].as_object().expect("plan properties");
        let mut named: Vec<&str> = properties.keys().map(String::as_str).collect();
        named.sort_unstable();
        let mut expected = plan_fields.to_vec();
        expected.sort_unstable();
        assert_eq!(named, expected, "{}", tool.name);
        for reference in serde_json::to_string(plan)
            .expect("json")
            .split("\"$ref\":\"")
            .skip(1)
        {
            let name = reference
                .split('"')
                .next()
                .expect("ref")
                .trim_start_matches("#/$defs/");
            assert!(
                schema["$defs"].get(name).is_some(),
                "{}: `{name}` resolves at the root",
                tool.name
            );
        }
    }
}

#[tokio::test]
async fn annotations_follow_effect() {
    let tools = listed().await;
    for (tool, entry) in tools.iter().zip(
        catalog()
            .iter()
            .filter(|e| e.exposure().offers(FrontEnd::Mcp)),
    ) {
        let hints = tool.annotations.as_ref().expect("annotations");
        assert_eq!(
            hints.read_only_hint,
            Some(entry.effect() == Effect::Read),
            "{}",
            tool.name
        );
        assert_eq!(
            hints.idempotent_hint,
            Some(entry.effect() == Effect::Read),
            "{}",
            tool.name
        );
        assert_eq!(hints.open_world_hint, Some(false));
        let destructive = match entry.effect() {
            Effect::Read => None,
            Effect::Write => Some(false),
            Effect::Destructive => Some(true),
        };
        assert_eq!(hints.destructive_hint, destructive, "{}", tool.name);
    }
}

#[tokio::test]
async fn every_mcp_tool_has_a_description() {
    for tool in listed().await {
        let description = tool.description.as_deref().unwrap_or_default();
        assert!(
            !description.trim().is_empty(),
            "{} has no description",
            tool.name
        );
    }
}

#[tokio::test]
async fn tool_list_is_identical_on_every_connection() {
    let first = serde_json::to_string(&listed().await).expect("json");
    let second = serde_json::to_string(&listed().await).expect("json");
    assert_eq!(first, second);
}
