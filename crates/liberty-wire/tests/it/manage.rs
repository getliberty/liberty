//! Management-plane bodies (MGMT-R §2.9).

use liberty_wire::manage::hooks::{HookRule, HookSettings};
use serde_json::json;

fn settings(body: serde_json::Value) -> HookSettings {
    serde_json::from_value(body).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn hook_settings_read_the_create_body() {
    // `D:hooks-api` create body, with the fields MW4 reads beside these.
    let hook = settings(json!({
        "type": "document", "name": "n", "dataset": "*", "url": "https://a.example/in",
        "httpMethod": "PATCH", "apiVersion": "v2021-03-25",
        "rule": {"on": ["create", "delete"], "filter": "_type == 'post'"},
        "includeDrafts": true, "headers": {"X-A": "1"}, "secret": "s", "isDisabledByUser": false
    }));
    assert_eq!(hook.http_method.as_deref(), Some("PATCH"));
    assert_eq!(
        hook.rule,
        HookRule {
            on: vec!["create".to_owned(), "delete".to_owned()],
            filter: Some("_type == 'post'".to_owned()),
            projection: None,
        }
    );
    assert!(hook.include_drafts && !hook.include_all_versions);
    assert_eq!(hook.headers.0, [("X-A".to_owned(), "1".to_owned())]);
}

#[test]
fn hook_headers_keep_every_entry_and_debug_hides_values() {
    let text = r#"{"dataset": "production", "url": "https://a.example", "apiVersion": "v1",
        "rule": {"on": ["create"]}, "secret": "hunter2",
        "headers": {"X-A": "token-1", "X-A": "token-2"}}"#;
    let hook: HookSettings = serde_json::from_str(text).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(hook.headers.0.len(), 2);
    let debug = format!("{hook:?}");
    assert!(
        !debug.contains("hunter2") && !debug.contains("token-"),
        "{debug}"
    );
}
