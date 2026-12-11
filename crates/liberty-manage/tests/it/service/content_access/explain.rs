//! Authorization, tenant isolation, and validation tests for `groq.explain`
//! through `liberty_manage::Service`.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use liberty_core::DatasetScope;
use liberty_manage::{
    Error, Mode, Outcome, Principal, ProjectIdentity, ProjectRole, Requirement, ValidationError,
    content,
};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::setup_member;
use crate::fake::{Lake, add_user, console, mcp, organization_admin, project_member};

struct RecordingExplainer;

impl content::GroqExplainer for RecordingExplainer {
    fn explain(
        &self,
        identity: ProjectIdentity,
        scope: DatasetScope,
        request: content::Explain,
    ) -> BoxFuture<'_, liberty_manage::Result<content::ExplainResult>> {
        Box::pin(async move {
            let resolved = identity
                .into_identity_for(&scope.project)
                .map_err(|source| Error::ContentRead(Box::new(source)))?;
            Ok(content::ExplainResult {
                result: json!([{"_id": "post-1", "caller": resolved.user_id()}]),
                elapsed_us: 410,
                compile_cache_hit: false,
                perspective: request.perspective.unwrap_or_else(|| "published".to_owned()),
                scans: vec![content::ExplainScan {
                    coverage: content::ScanCoverage(liberty_store::Coverage::Exact),
                    fallback: None,
                    sql: resolved.is_administrator().then(|| {
                        "SELECT d.id, d.body::text FROM public.documents d WHERE d.dataset_id = $1 AND (d.type = $2::text) ORDER BY d.id ASC LIMIT $3::int8 OFFSET $4::int8".to_owned()
                    }),
                }],
            })
        })
    }
}

fn user(id: &str) -> Principal {
    Principal::User(id.parse().unwrap())
}

#[sqlx::test(migrations = false)]
async fn groq_explain_authorizes_direct_member_and_rejects_foreign_and_org_only_callers(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::with_principals(
        pool,
        connect,
        &[
            (
                user("u-admin"),
                project_member("p1", &[ProjectRole::Administrator]),
            ),
            (
                user("u-viewer"),
                project_member("p1", &[ProjectRole::Viewer]),
            ),
            (user("u-org-only"), organization_admin("acme")),
            (
                user("u-revoked"),
                project_member("p1", &[ProjectRole::Viewer]),
            ),
        ],
    )
    .await;
    let (admin, _) = setup_member(&lake, "u-admin", "administrator", "read").await;
    let (viewer, _) = setup_member(&lake, "u-viewer", "viewer", "read").await;
    let org_only = add_user(&lake, "u-org-only", "org@example.com").await;
    let revoked = add_user(&lake, "u-revoked", "revoked@example.com").await;
    let foreign = add_user(&lake, "u-foreign", "foreign@example.com").await;

    let service = lake
        .service()
        .with_groq_explainer(lake.store(), Arc::new(RecordingExplainer));

    let input = json!({
        "project": "p1",
        "dataset": "production",
        "query": r#"*[_type == "post"] | order(_createdAt desc)[0...5]"#,
    });

    // Direct project admin succeeds and receives parameterized SQL.
    let Outcome::Applied(admin_out) = service
        .run_named(
            &console(&admin),
            "groq.explain",
            input.clone(),
            Mode::Apply,
            None,
        )
        .await
        .expect("direct project admin runs groq.explain")
    else {
        panic!("expected Applied");
    };
    assert_eq!(admin_out["elapsedUs"], 410);
    assert_eq!(admin_out["perspective"], "published");
    assert_eq!(admin_out["scans"][0]["coverage"], "exact");
    assert!(
        admin_out["scans"][0]["sql"]
            .as_str()
            .unwrap()
            .contains("$2::text")
    );

    // Direct project viewer succeeds with coverage but no SQL (SEC-9).
    let Outcome::Applied(viewer_out) = service
        .run_named(
            &console(&viewer),
            "groq.explain",
            input.clone(),
            Mode::Apply,
            None,
        )
        .await
        .expect("direct project viewer runs groq.explain")
    else {
        panic!("expected Applied");
    };
    assert_eq!(viewer_out["scans"][0]["coverage"], "exact");
    assert!(viewer_out["scans"][0].get("sql").is_none());

    // Org-only administrator without direct project membership is forbidden.
    let org_err = service
        .run_named(
            &console(&org_only),
            "groq.explain",
            input.clone(),
            Mode::Apply,
            None,
        )
        .await
        .expect_err("org-only admin without direct membership must not read dataset content");
    assert!(
        matches!(org_err, Error::Forbidden { .. }),
        "got {org_err:?}"
    );

    // Removed direct project membership fails live `project_identity` even if
    // stale management memberships still list the project.
    let revoked_err = service
        .run_named(
            &console(&revoked),
            "groq.explain",
            input.clone(),
            Mode::Apply,
            None,
        )
        .await
        .expect_err("caller without live direct project membership must be rejected");
    assert!(
        matches!(
            revoked_err,
            Error::Forbidden {
                missing: Requirement::ContentRead
            }
        ),
        "got {revoked_err:?}"
    );

    // Foreign user with no access to project p1 gets NotFound (zero tenant leak).
    let foreign_err = service
        .run_named(&console(&foreign), "groq.explain", input, Mode::Apply, None)
        .await
        .expect_err("foreign caller must be rejected");
    assert!(
        matches!(foreign_err, Error::NotFound(_)),
        "got {foreign_err:?}"
    );
}

#[sqlx::test(migrations = false)]
async fn groq_explain_rejects_blank_query_and_unwired_service(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::with_principals(
        pool,
        connect,
        &[(
            user("u-admin"),
            project_member("p1", &[ProjectRole::Administrator]),
        )],
    )
    .await;
    let (admin, _) = setup_member(&lake, "u-admin", "administrator", "read").await;

    let unwired = lake.service();
    let blank_err = unwired
        .run_named(
            &console(&admin),
            "groq.explain",
            json!({
                "project": "p1",
                "dataset": "production",
                "query": "   ",
            }),
            Mode::Apply,
            None,
        )
        .await
        .expect_err("blank query rejected");
    assert!(
        matches!(
            blank_err,
            Error::Invalid(ValidationError::Field { field: "query", .. })
        ),
        "got {blank_err:?}"
    );

    let unwired_err = unwired
        .run_named(
            &console(&admin),
            "groq.explain",
            json!({
                "project": "p1",
                "dataset": "production",
                "query": "*",
            }),
            Mode::Apply,
            None,
        )
        .await
        .expect_err("unwired explainer returns NotOffered");
    assert!(
        matches!(unwired_err, Error::NotOffered { .. }),
        "got {unwired_err:?}"
    );
}

#[sqlx::test(migrations = false)]
async fn groq_explain_is_rejected_on_mcp_and_cli(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::with_principals(
        pool,
        connect,
        &[(
            user("u-admin"),
            project_member("p1", &[ProjectRole::Administrator]),
        )],
    )
    .await;
    let (admin, _) = setup_member(&lake, "u-admin", "administrator", "read").await;
    let service = lake
        .service()
        .with_groq_explainer(lake.store(), Arc::new(RecordingExplainer));
    let input = json!({
        "project": "p1",
        "dataset": "production",
        "query": "*",
    });
    for ctx in [mcp(&admin), crate::fake::operator()] {
        let err = service
            .run_named(&ctx, "groq.explain", input.clone(), Mode::Apply, None)
            .await
            .expect_err("groq.explain must be rejected outside the Console");
        assert!(
            matches!(err, Error::NotOffered { .. }),
            "expected NotOffered for {:?}, got {err:?}",
            ctx.channel()
        );
    }
}
