//! Full command matrix for `project.content_policy.set`: authorization,
//! foreign/missing targets, validation, dry run, `project.get` &
//! `project.overview` visibility, audit logging, and rollback.

use liberty_core::ContentMcpPolicy;
use liberty_manage::{Error, Missing, Mode, Outcome, Requirement, TargetLevel, ValidationError};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::update::{apply_named, dev_user, lake};
use crate::fake::{http, mcp, operator, refused, robot};

#[sqlx::test(migrations = false)]
async fn project_content_policy_set_matrix_and_rollback(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();

    // Unauthorized project/org roles are refused.
    for caller in ["p1-editor", "p1-dev", "acme-admin"] {
        refused(
            apply_named(
                &service,
                &mcp(&robot(caller)),
                "project.content_policy.set",
                json!({"project": "p1", "policy": "publish"}),
                None,
            )
            .await,
            |error| {
                matches!(
                    error,
                    Error::Forbidden {
                        missing: Requirement::Grant(_)
                    }
                )
            },
        );
    }

    // Foreign and missing projects answer NotFound(Project).
    for (caller, project) in [
        ("rival-admin", "p1"),
        ("p1-admin", "r1"),
        ("p1-admin", "nope"),
    ] {
        refused(
            apply_named(
                &service,
                &mcp(&robot(caller)),
                "project.content_policy.set",
                json!({"project": project, "policy": "read"}),
                None,
            )
            .await,
            |error| {
                matches!(
                    error,
                    Error::NotFound(Missing::Target(TargetLevel::Project))
                )
            },
        );
    }

    // Invalid policy values and unknown fields fail decoding before store access.
    for bad in [
        json!({"project": "p1", "policy": "write"}),
        json!({"project": "p1", "policy": ""}),
        json!({"project": "p1", "policy": "Read"}),
        json!({"project": "p1", "policy": "read", "extra": true}),
    ] {
        refused(
            apply_named(
                &service,
                &mcp(&dev_user()),
                "project.content_policy.set",
                bad,
                None,
            )
            .await,
            |error| matches!(error, Error::Invalid(ValidationError::Input(_))),
        );
    }

    // HTTP does not offer Liberty-only management commands (CLI + MCP + Console only).
    refused(
        apply_named(
            &service,
            &http(&dev_user()),
            "project.content_policy.set",
            json!({"project": "p1", "policy": "publish"}),
            None,
        )
        .await,
        |error| matches!(error, Error::NotOffered { .. }),
    );

    // Dry run records before/after policy and writes nothing.
    let dry = service
        .run_named(
            &mcp(&dev_user()),
            "project.content_policy.set",
            json!({"project": "p1", "policy": "publish"}),
            Mode::DryRun,
            None,
        )
        .await
        .unwrap();
    let Outcome::WouldApply(plan) = dry else {
        panic!("expected WouldApply, got {dry:?}");
    };
    assert_eq!(
        serde_json::to_value(plan.change()).unwrap(),
        json!({
            "before": {"projectId": "p1", "contentMcpPolicy": "drafts"},
            "after": {"projectId": "p1", "contentMcpPolicy": "publish"},
        })
    );
    let stored: String =
        sqlx::query_scalar("SELECT content_mcp_policy FROM projects WHERE project_id = 'p1'")
            .fetch_one(lake.pool())
            .await
            .unwrap();
    assert_eq!(stored, "drafts");

    // Authorized apply over MCP and CLI updates policy and surfaces in get + overview.
    for (ctx, target) in [
        (mcp(&dev_user()), ContentMcpPolicy::Publish),
        (mcp(&robot("p1-admin")), ContentMcpPolicy::Read),
        (operator(), ContentMcpPolicy::Drafts),
    ] {
        let updated = apply_named(
            &service,
            &ctx,
            "project.content_policy.set",
            json!({"project": "p1", "policy": target.as_str()}),
            None,
        )
        .await
        .unwrap();
        assert_eq!(updated["contentMcpPolicy"], target.as_str());

        let got = apply_named(
            &service,
            &mcp(&dev_user()),
            "project.get",
            json!({"project": "p1"}),
            None,
        )
        .await
        .unwrap();
        assert_eq!(got["contentMcpPolicy"], target.as_str());

        let overview = apply_named(
            &service,
            &mcp(&dev_user()),
            "project.overview",
            json!({"project": "p1"}),
            None,
        )
        .await
        .unwrap();
        assert_eq!(overview["contentMcpPolicy"], target.as_str());
    }

    let log = lake.log().await;
    assert_eq!(log.committed.len(), 3);
    let first_change: Value =
        serde_json::from_str(log.committed[0].change.as_deref().unwrap()).unwrap();
    assert_eq!(
        first_change,
        json!({
            "before": {"projectId": "p1", "contentMcpPolicy": "drafts"},
            "after": {"projectId": "p1", "contentMcpPolicy": "publish"},
        })
    );

    // Audit failure rolls back the policy update in the same transaction.
    lake.fail_on("INSERT", "audit_events").await;
    refused(
        apply_named(
            &service,
            &mcp(&dev_user()),
            "project.content_policy.set",
            json!({"project": "p1", "policy": "publish"}),
            None,
        )
        .await,
        |error| matches!(error, Error::Store(_)),
    );
    let stored: String =
        sqlx::query_scalar("SELECT content_mcp_policy FROM projects WHERE project_id = 'p1'")
            .fetch_one(lake.pool())
            .await
            .unwrap();
    assert_eq!(stored, "drafts");
}
