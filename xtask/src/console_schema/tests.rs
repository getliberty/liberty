//! The generated contract: references, components and `--check`.

use super::*;

fn resolve<'a>(doc: &'a Value, node: &'a Value) -> &'a Value {
    if let Some(reference) = node["$ref"].as_str() {
        assert!(
            reference.starts_with("#/components/schemas/"),
            "{reference}"
        );
        return doc.pointer(&reference[1..]).unwrap();
    }
    node
}

fn check_references(doc: &Value, node: &Value) {
    match node {
        Value::Object(object) => {
            assert!(!object.contains_key("$defs"));
            resolve(doc, node);
            for child in object.values() {
                check_references(doc, child);
            }
        }
        Value::Array(children) => {
            for child in children {
                check_references(doc, child);
            }
        }
        _ => {}
    }
}

fn result<'a>(doc: &'a Value, name: &str) -> &'a Value {
    let path = &doc["paths"][format!("/console/api/v1/commands/{name}")];
    let response = &path["post"]["responses"]["200"]["content"]["application/json"]["schema"];
    assert_eq!(response["required"], json!(["result"]));
    resolve(doc, &response["properties"]["result"])
}

#[test]
fn only_explicit_commands_have_json_posts_with_resolvable_references() {
    let doc = document().unwrap();
    assert_eq!(doc["openapi"], "3.1.0");
    check_references(&doc, &doc);
    let paths = doc["paths"].as_object().unwrap();
    let exposed = catalog()
        .iter()
        .filter(|e| e.exposure().offers(FrontEnd::Console));
    assert_eq!(paths.len(), exposed.clone().count());
    for entry in exposed {
        let name = entry.name();
        let path = &paths[&format!("/console/api/v1/commands/{name}")];
        assert_eq!(path.as_object().unwrap().len(), 1);
        let post = &path["post"];
        assert_eq!(post["x-liberty-command"], name.as_str());
        assert_eq!(post["x-liberty-effect"], json!(entry.effect()));
        let body = &post["requestBody"];
        assert_eq!(body["required"], true);
        let mut input = resolve(&doc, &body["content"]["application/json"]["schema"]);
        if entry.effect() != Effect::Read {
            assert_eq!(input["additionalProperties"], false);
            input = resolve(&doc, &input["properties"]["input"]);
        }
        assert_eq!(input["additionalProperties"], false);
    }
    assert_eq!(
        paths["/console/api/v1/commands/project.list"]["post"]["operationId"],
        "projectList"
    );
}

#[test]
fn shared_summaries_keep_their_type_identity() {
    let doc = document().unwrap();
    let org = result(&doc, "org.get");
    let project = result(&doc, "project.get");
    assert!(org["properties"]["name"].is_object());
    assert!(project["properties"]["organizationId"].is_object());
    assert_ne!(org, project);
    let components = &doc["components"]["schemas"];
    assert_eq!(org, &components["OrgSummary"]);
    assert_eq!(project, &components["ProjectSummary"]);
    let items = &result(&doc, "project.list")["items"];
    assert!(std::ptr::eq(resolve(&doc, items), project));
    assert!(
        result(&doc, "schema.get")["anyOf"]
            .as_array()
            .unwrap()
            .iter()
            .any(|schema| schema["type"] == "null")
    );
}

fn post<'a>(doc: &'a Value, name: &str) -> &'a Value {
    &doc["paths"][format!("/console/api/v1/commands/{name}")]["post"]
}

fn json_schema<'a>(doc: &'a Value, node: &'a Value) -> &'a Value {
    resolve(doc, &node["content"]["application/json"]["schema"])
}

#[test]
fn writes_post_an_envelope_and_document_their_plan_and_refusals() {
    let doc = document().unwrap();
    let components = &doc["components"]["schemas"];
    for (name, destructive) in [("invite.create", false), ("invite.revoke", true)] {
        let post = post(&doc, name);
        let request = json_schema(&doc, &post["requestBody"]);
        let mut fields: Vec<&String> = request["properties"].as_object().unwrap().keys().collect();
        fields.sort();
        let expected = if destructive {
            vec!["confirm", "dryRun", "input"]
        } else {
            vec!["dryRun", "input"]
        };
        assert_eq!(fields, expected, "{name}");
        assert_eq!(request["required"], json!(["input"]));
        let success = json_schema(&doc, &post["responses"]["200"]);
        let [applied, planned] = success["oneOf"].as_array().unwrap().as_slice() else {
            panic!("{success}");
        };
        assert_eq!(applied["required"], json!(["result"]));
        assert_eq!(resolve(&doc, planned)["required"], json!(["plan"]));
        let conflict = json_schema(&doc, &post["responses"]["409"]);
        let refusal = &components["ConsoleRefusal"];
        if destructive {
            let [question, other] = conflict["oneOf"].as_array().unwrap().as_slice() else {
                panic!("{conflict}");
            };
            let question = resolve(&doc, question);
            assert_eq!(question["required"], json!(["confirmation"]));
            assert_eq!(resolve(&doc, other), refusal);
        } else {
            assert_eq!(conflict, refusal);
        }
    }
    for template in ["ConsoleWriteRequest", "ConsoleApplied"] {
        assert!(components.get(template).is_none(), "{template} is inlined");
    }
    let read = post(&doc, "invite.list");
    assert!(read["responses"].get("409").is_none());
    assert_eq!(read["x-liberty-effect"], "read");
}

#[test]
fn conflicting_types_are_refused_instead_of_overwriting_existing_components() {
    let project = catalog()
        .iter()
        .find(|e| e.name().as_str() == "project.get")
        .unwrap();
    let mut schemas = Map::new();
    schemas.insert("ProjectSummary".to_owned(), json!({"type": "string"}));
    let registered = register(project.name().as_str(), &mut schemas, |inputs, outputs| {
        project.subschemas(inputs, outputs)
    });
    assert!(registered.is_err());
}

#[test]
fn check_rejects_missing_or_stale_output_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let output = Utf8PathBuf::from_path_buf(dir.path().join("codegen/openapi.json")).unwrap();
    let run = |check| {
        super::run(Args {
            output: output.clone(),
            check,
        })
    };
    assert!(run(true).is_err());
    assert!(!output.parent().unwrap().exists());
    run(false).unwrap();
    run(true).unwrap();
    std::fs::write(&output, "stale").unwrap();
    assert!(run(true).is_err());
    assert_eq!(std::fs::read_to_string(output).unwrap(), "stale");
}
