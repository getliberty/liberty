//! Scope-specific discovery, project binding and permission checks.

use liberty_core::Limits;
use liberty_manage::{Error, Requirement};
use liberty_mcp::{DiscoveryScope, McpConfig};

use crate::support::{Client, FakeGateway, call, connect_configured, error_code};

#[tokio::test]
async fn discovery_exposes_only_its_read_tools() {
    let project = DiscoveryScope::Project("p1".parse().unwrap());
    let projects = &[
        "org_list",
        "org_get",
        "project_list",
        "project_get",
        "dataset_list",
        "schema_list",
        "schema_get",
    ][..];
    // Admin discovery follows the console's read allowlist, in catalog order.
    let admin = &[
        "org_list",
        "org_get",
        "org_member_list",
        "project_list",
        "project_get",
        "project_overview",
        "dataset_list",
        "dataset_mirror_status",
        "schema_list",
        "schema_get",
        "cors_list",
        "principal_me",
        "token_list",
        "role_list",
        "member_list",
        "invite_list",
        "access_request_list",
        "hook_list",
        "hook_messages",
        "hook_attempts",
        "audit_list",
        "instance_metrics",
    ][..];
    for (scope, names) in [
        (DiscoveryScope::Admin, admin),
        (DiscoveryScope::Projects, projects),
        (project, &projects[3..]),
        (
            DiscoveryScope::ProjectContent("p1".parse().unwrap()),
            &[
                "document_get",
                "groq_query",
                "document_create",
                "document_patch",
                "document_replace",
                "version_create",
                "document_discard",
                "document_publish",
                "document_unpublish",
                "document_delete",
                "release_create",
                "release_edit",
                "release_publish",
                "release_schedule",
                "release_unschedule",
                "release_archive",
                "release_unarchive",
                "release_delete",
                "project_get",
                "dataset_list",
                "schema_list",
                "schema_get",
            ],
        ),
    ] {
        let gateway = FakeGateway::ok();
        let config = McpConfig::discovery(&Limits::DEFAULT, scope).expect("config");
        let client = connect_configured(gateway.clone(), Client::default(), config).await;
        let tools = client.list_all_tools().await.expect("tools/list");
        let listed: Vec<_> = tools.iter().map(|tool| tool.name.as_ref()).collect();
        assert_eq!(listed, names);
        for name in [
            "org_list",
            "org_get",
            "org_create",
            "org_update",
            "org_delete",
            "project_list",
            "project_choices",
            "project_update",
            "project_delete",
            "role_list",
            "member_list",
            "audit_list",
            "cors_list",
            "dataset_delete",
            "document_get",
            "groq_query",
            "groq_explain",
        ] {
            if !names.contains(&name) {
                call(&client, name, serde_json::json!({}))
                    .await
                    .expect_err("hidden");
            }
        }
        assert!(gateway.seen().is_empty(), "the gateway was reached");
    }
}

#[tokio::test]
async fn discovery_checks_project_before_dispatch_even_with_a_broad_token() {
    for scope in [
        DiscoveryScope::Project("p1".parse().unwrap()),
        DiscoveryScope::ProjectContent("p1".parse().unwrap()),
    ] {
        let gateway = FakeGateway::ok();
        let config = McpConfig::discovery(&Limits::DEFAULT, scope).expect("config");
        let client = connect_configured(gateway.clone(), Client::default(), config).await;
        let tools = client.list_all_tools().await.expect("tools/list");
        for entry in &tools {
            for args in [
                serde_json::json!({"project": "p2"}),
                serde_json::json!({}),
                serde_json::json!({"project": 3}),
            ] {
                let refused = call(&client, entry.name.clone(), args)
                    .await
                    .expect("tool error");
                assert_eq!(error_code(&refused), "invalid_field");
            }
            let result = call(
                &client,
                entry.name.clone(),
                serde_json::json!({"project":"p1"}),
            )
            .await
            .expect("bound project");
            assert_ne!(result.is_error, Some(true));
        }
        let seen = gateway.seen();
        assert_eq!(seen.len(), tools.len());
        assert!(
            seen.iter()
                .all(|call| call.input == serde_json::json!({"project":"p1"}))
        );
    }
}

#[tokio::test]
async fn multi_project_discovery_still_requires_gateway_permission() {
    for scope in [DiscoveryScope::Projects, DiscoveryScope::Admin] {
        let gateway = FakeGateway::answering(|_| {
            Err(Error::Forbidden {
                missing: Requirement::Holder,
            })
        });
        let config = McpConfig::discovery(&Limits::DEFAULT, scope).expect("config");
        let client = connect_configured(gateway.clone(), Client::default(), config).await;
        let refused = call(&client, "project_list", serde_json::json!({}))
            .await
            .expect("tool error");
        assert_eq!(error_code(&refused), "forbidden");
        assert_eq!(gateway.seen().len(), 1);
    }
}
