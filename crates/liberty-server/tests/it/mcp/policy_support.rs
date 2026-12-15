//! Shared helpers for stdio and remote OAuth Content MCP policy tests.

use std::process::Stdio;
use std::time::Duration;

use liberty_mcp::TOKEN_ENV;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::time::timeout;

use super::{Pipe, command, liberty};

pub(super) const ADMIN_TOOLS: &[&str] = &[
    "project_content_policy_set",
    "project_update",
    "project_delete",
    "member_set_role",
    "token_create",
    "dataset_delete",
    "org_create",
    "audit_list",
];

pub(super) fn set_policy(db: &str, project: &str, policy: &str) {
    liberty(
        db,
        &[
            "project",
            "content-policy",
            "--project",
            project,
            "--policy",
            policy,
        ],
    );
}

pub(super) fn assert_forbidden(reply: &Value, context: &str) {
    assert_eq!(reply["result"]["isError"], true, "{context}: {reply}");
    let text = reply["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(text.starts_with("forbidden:"), "{context}: {reply}");
}

pub(super) fn assert_applied(reply: &Value, context: &str) {
    assert_eq!(
        reply["result"]["structuredContent"]["outcome"], "applied",
        "{context}: {reply}"
    );
}

pub(super) fn draft_create_args(project: &str, id: &str, title: &str) -> Value {
    json!({
        "project": project,
        "dataset": "d1",
        "publishedId": id,
        "attributes": {"_id": format!("drafts.{id}"), "_type": "post", "title": title}
    })
}

pub(super) async fn session_with_elicitation(
    url: &str,
    token: &str,
    project: &str,
) -> (tokio::process::Child, Pipe) {
    let mut child = command(url)
        .args(["--stdio", "--content-project", project])
        .env(TOKEN_ENV, token)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut pipe = Pipe {
        input: child.stdin.take().unwrap(),
        output: BufReader::new(child.stdout.take().unwrap()),
    };
    let init = json!({
        "protocolVersion": "2025-11-25",
        "capabilities": {"elicitation": {"form": {}}},
        "clientInfo": {"name": "local-test", "version": "1"}
    });
    let reply = pipe.request(1, "initialize", init).await;
    assert!(reply["result"]["capabilities"]["tools"].is_object());
    pipe.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .await;
    (child, pipe)
}

pub(super) async fn call_tool(pipe: &mut Pipe, id: u32, name: &str, arguments: Value) -> Value {
    pipe.request(
        id,
        "tools/call",
        json!({"name": name, "arguments": arguments}),
    )
    .await
}

pub(super) async fn call_applied(pipe: &mut Pipe, id: u32, name: &str, arguments: Value) {
    assert_applied(&call_tool(pipe, id, name, arguments).await, name);
}

pub(super) async fn call_elicited(
    pipe: &mut Pipe,
    id: u32,
    name: &str,
    arguments: Value,
    typed: &str,
) -> Value {
    pipe.send(json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    }))
    .await;
    let mut line = String::new();
    timeout(Duration::from_secs(15), pipe.output.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    let first: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(first["method"], "elicitation/create", "{first}");
    pipe.send(json!({
        "jsonrpc": "2.0",
        "id": first["id"].clone(),
        "result": {"action": "accept", "content": {"confirm": typed}},
    }))
    .await;
    line.clear();
    timeout(Duration::from_secs(15), pipe.output.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    let reply: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(reply["id"], id, "{reply}");
    reply
}
