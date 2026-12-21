//! MCP discovery over the built binary's stdio and HTTP transports. Human review: auth.
mod content;
mod content_discard_oracle;
mod content_policy;
mod content_revision;
mod http;
mod oauth;
mod policy_support;
mod schemas;

use std::process::Stdio;
use std::time::Duration;

use liberty_core::RobotId;
use liberty_mcp::TOKEN_ENV;
use liberty_store::{PrincipalKind, RobotResourceKind, Store, StoreOptions};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

use crate::token_cli::harness::{create, liberty, list_json, prepare, url_of};

fn command(url: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_liberty"));
    cmd.env_clear()
        .env("LIBERTY_DATABASE_URL", url)
        .env("RUST_LOG", "info,rmcp::service=trace")
        .arg("mcp")
        .kill_on_drop(true);
    cmd
}

#[tokio::test]
async fn requires_explicit_stdio_scope_and_environment_credential() {
    let url = "postgres://u@127.0.0.1:1/db";
    for args in [
        &["--admin"][..],
        &["--stdio"],
        &["--stdio", "--oauth-content-client", "test"],
        &[
            "--http",
            "127.0.0.1:8888",
            "--host",
            "example.test",
            "--oauth-content-client",
            "test",
        ],
        &["--stdio", "--admin", "--content-project", "p1"],
        &["--stdio", "--projects", "--content-project", "p1"],
        &[
            "--http",
            "127.0.0.1:8888",
            "--host",
            "example.test",
            "--content-project",
            "p1",
        ],
        &["--stdio", "--admin", "--project", "p1"],
        &["--stdio", "--admin", "--token", "abc"],
    ] {
        let out = command(url).args(args).output().await.unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
    let out = command(url)
        .args(["--stdio", "--project", "p1"])
        .env("LIBERTY_DEV_TOKEN", "dev-only")
        .output()
        .await
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(out.stdout.len(), 0);
    assert!(String::from_utf8_lossy(&out.stderr).contains(TOKEN_ENV));
}

struct Pipe {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Pipe {
    async fn send(&mut self, message: Value) {
        self.input
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn request(&mut self, id: u32, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await;
        let mut line = String::new();
        timeout(Duration::from_secs(15), self.output.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        let reply: Value = serde_json::from_str(&line).expect("stdout carries only MCP");
        assert_eq!(reply["id"], id);
        reply
    }

    async fn initialize(&mut self) {
        let params = json!({
            "protocolVersion":"2025-11-25","capabilities":{},
            "clientInfo":{"name":"local-test","version":"1"}
        });
        let reply = self.request(1, "initialize", params).await;
        assert!(reply["result"]["capabilities"]["tools"].is_object());
        self.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await;
    }
}

#[sqlx::test(migrations = false)]
async fn stdio_session_uses_token_principal(_pool: PgPoolOptions, connect: PgConnectOptions) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);
    let token = create(&url, "p1", "administrator", "local discovery");
    let denied = command(&url)
        .args(["--stdio", "--admin"])
        .env(TOKEN_ENV, &token)
        .output()
        .await
        .unwrap();
    assert!(!denied.status.success());
    assert_eq!(denied.stdout.len(), 0);
    let reason = String::from_utf8_lossy(&denied.stderr);
    assert!(!reason.contains(&token));
    assert!(reason.contains(TOKEN_ENV));

    let (child, mut pipe) = session(&url, &token, &["--project", "p1"]).await;
    let get = json!({"name":"project_get","arguments":{"project":"p1"}});
    let reply = pipe.request(2, "tools/call", get.clone()).await;
    assert_eq!(
        reply["result"]["structuredContent"]["outcome"], "applied",
        "{reply}"
    );
    let tokens = list_json(&url, "p1");
    let id = tokens[0]["id"].as_str().unwrap();
    liberty(&url, &["token", "revoke", "--project", "p1", id]);
    let refused = pipe.request(3, "tools/call", get.clone()).await;
    assert!(refused["error"].is_object(), "{refused}");
    finish(child, pipe, &token).await;
}

async fn session(url: &str, token: &str, scope: &[&str]) -> (Child, Pipe) {
    let mut child = command(url)
        .arg("--stdio")
        .args(scope)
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
    pipe.initialize().await;
    (child, pipe)
}

async fn finish(child: Child, pipe: Pipe, token: &str) {
    drop(pipe);
    let output = timeout(Duration::from_secs(15), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    let log = String::from_utf8(output.stderr).unwrap();
    assert!(!log.contains(token));
    assert!(!log.contains("local-test"));
    assert!(!log.contains("private-content-canary"));
    assert!(!log.contains("structuredContent"));
    assert!(output.status.success(), "{log}");
}

/// Keep the same process and token while revoking project and instance
/// standing separately. Neither may be cached from the handshake.
#[sqlx::test(migrations = false)]
async fn admin_discovery_rechecks_grants_and_admin_standing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url, &["p1", "p2"]);
    let token = create(&url, "p1", "viewer", "discovery");
    let store = Store::from_pool(pool.connect_lazy_with(connect), StoreOptions::TEST).unwrap();
    let robot = grant_admin(&url, &store).await;
    let admins = store.access().instance_admins();
    let (child, mut pipe) = session(&url, &token, &["--admin"]).await;
    let list = json!({"name":"project_list","arguments":{}});
    let reply = pipe.request(2, "tools/call", list.clone()).await;
    let projects = reply["result"]["structuredContent"]["result"]
        .as_array()
        .expect("project list");
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0]["id"], "p1");
    let datasets = project_tool("dataset_list");
    let roles = project_tool("role_list");
    let members = project_tool("member_list");
    let reply = pipe.request(3, "tools/call", datasets.clone()).await;
    assert_eq!(
        reply["result"]["structuredContent"]["result"][0]["name"],
        "d1"
    );
    let reply = pipe.request(4, "tools/call", roles.clone()).await;
    assert_eq!(
        reply["result"]["structuredContent"]["result"][0]["name"],
        "administrator"
    );
    let reply = pipe.request(5, "tools/call", members.clone()).await;
    assert_eq!(reply["result"]["structuredContent"]["result"], json!([]));

    assert!(
        store
            .access()
            .robot_memberships()
            .remove(&robot, RobotResourceKind::Project, "p1")
            .await
            .unwrap()
    );
    assert_no_discovery_grants(&mut pipe, list.clone(), [datasets, roles, members]).await;
    let activity = json!({"name":"audit_list","arguments":{"limit":1}});
    let reply = pipe.request(12, "tools/call", activity).await;
    let events = &reply["result"]["structuredContent"]["result"];
    assert_eq!(events[0]["command"], "member.list", "{reply}");
    assert_eq!(events[0]["outcome"], "denied");

    assert!(
        admins
            .revoke(PrincipalKind::Robot, robot.as_str())
            .await
            .unwrap()
    );
    let refused = pipe.request(13, "tools/call", list).await;
    assert!(refused["error"].is_object(), "{refused}");
    finish(child, pipe, &token).await;
}

fn project_tool(name: &str) -> Value {
    json!({"name":name,"arguments":{"project":"p1"}})
}

async fn assert_no_discovery_grants(
    pipe: &mut Pipe,
    list: Value,
    [datasets, roles, members]: [Value; 3],
) {
    let reply = pipe.request(6, "tools/call", list).await;
    assert_eq!(reply["result"]["structuredContent"]["result"], json!([]));
    let get = project_tool("project_get");
    let schemas = json!({"name":"schema_list","arguments":{"project":"p1","dataset":"d1"}});
    for (id, params) in [
        (7, get),
        (8, datasets),
        (9, schemas),
        (10, roles),
        (11, members),
    ] {
        let reply = pipe.request(id, "tools/call", params).await;
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert!(
            reply["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("forbidden:"),
            "{reply}"
        );
    }
}

async fn grant_admin(url: &str, store: &Store) -> RobotId {
    let robot: RobotId = list_json(url, "p1")[0]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let admins = store.access().instance_admins();
    admins
        .grant(PrincipalKind::Robot, robot.as_str(), "bootstrap")
        .await
        .unwrap();

    robot
}
