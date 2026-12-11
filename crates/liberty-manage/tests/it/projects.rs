//! `project.create`: who may create a project (an administrator of its
//! organization, or the local operator; a project administrator cannot
//! even see the organization as a target), what a person who creates one
//! holds in it from its first commit (administrator), dry runs, refused
//! names, the audit row, and a failed membership rolling the project back.
//! - `default_cors`: Studio's development origin, added with the project.
//!
//! `project.overview`: `overview`.

mod content_policy;
mod default_cors;
mod delete;
mod overview;
mod update;

use liberty_manage::projects::{Create, Created, Get};
use liberty_manage::{
    CallContext, Error, Memberships, Missing, Mode, OrganizationMembership, OrganizationRole,
    Outcome, Principal, ProjectRole, Requirement, Service, TargetLevel, ValidationError,
};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{
    Lake, add_user, http, mcp, operator, organization_admin, project_member, refused, robot,
};

/// `alice` administers `acme` (a person), `ci` administers `acme` (a
/// robot), `rival` administers `rival`, `member` is a plain member of
/// `acme`, `p1admin` administers project `p1` only.
async fn lake(pool: PgPoolOptions, connect: PgConnectOptions) -> Lake {
    let member = Memberships {
        organizations: vec![OrganizationMembership {
            organization: "acme".parse().unwrap(),
            roles: vec![OrganizationRole::Member],
        }],
        ..Memberships::default()
    };
    let principals = [
        (alice(), organization_admin("acme")),
        (robot("ci"), organization_admin("acme")),
        (robot("rival"), organization_admin("rival")),
        (robot("member"), member),
        (
            robot("p1admin"),
            project_member("p1", &[ProjectRole::Administrator]),
        ),
    ];
    let lake = Lake::with_principals(pool, connect, &principals).await;
    add_user(&lake, "alice", "alice@example.test").await;
    lake
}

fn alice() -> Principal {
    Principal::User("alice".parse().unwrap())
}

/// A create as the CLI sends it: with Studio's development origin.
fn create(organization: &str, name: &str) -> Create {
    Create {
        organization: organization.parse().unwrap(),
        display_name: name.to_owned(),
        create_default_cors_origin: true,
    }
}

async fn applied(service: &Service, ctx: &CallContext, command: Create) -> Result<Created, Error> {
    match service.run(ctx, command, Mode::Apply, None).await? {
        Outcome::Applied(output) => Ok(output),
        Outcome::WouldApply(event) => panic!("applied, not planned: {event:?}"),
    }
}

/// Every direct membership of `project`, as `<user> <role>`.
async fn members(lake: &Lake, project: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT user_id || ' ' || role_name FROM memberships WHERE project_id = $1 ORDER BY 1",
    )
    .bind(project)
    .fetch_all(lake.pool())
    .await
    .unwrap()
}

/// Every project id, sorted.
async fn projects(lake: &Lake) -> Vec<String> {
    sqlx::query_scalar("SELECT project_id FROM projects ORDER BY 1")
        .fetch_all(lake.pool())
        .await
        .unwrap()
}

#[sqlx::test(migrations = false)]
async fn a_person_who_creates_a_project_administers_it(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let made = applied(&lake.service(), &http(&alice()), create("acme", "  Blog  "))
        .await
        .unwrap();
    let id = made.project.id.to_string();
    assert!(
        id.len() == 8
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
        "Sanity-shaped: {id}"
    );
    assert_eq!(
        (
            made.project.organization_id.as_str(),
            made.project.display_name.as_str(),
            made.creator
                .as_ref()
                .map(|c| (c.user_id.as_str(), c.role_name.as_str())),
        ),
        ("acme", "Blog", Some(("alice", "administrator"))),
        "the name is stored trimmed"
    );
    assert!(made.created_at.ends_with('Z'), "{}", made.created_at);
    assert_eq!(members(&lake, &id).await, ["alice administrator"]);

    let log = lake.log().await;
    let [row] = log.committed.as_slice() else {
        panic!("{:?}", log.committed);
    };
    assert_eq!(
        (
            row.command.as_str(),
            row.target.as_str(),
            row.actor_id.as_str()
        ),
        ("project.create", "acme", "alice")
    );
    assert_eq!(
        (row.organization_id.as_deref(), row.project_id.as_deref()),
        (Some("acme"), None)
    );
    let change: Value = serde_json::from_str(row.change.as_deref().unwrap()).unwrap();
    assert_eq!(
        change,
        json!({"after": {"organizationId": "acme", "administrator": "alice",
                         "role": "administrator", "id": id,
                         "corsOrigin": "http://localhost:3333", "allowCredentials": true}}),
        "ids, the role and the origin only; never the name"
    );
}

#[sqlx::test(migrations = false)]
async fn robots_and_the_operator_create_without_joining(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    for ctx in [mcp(&robot("ci")), operator()] {
        let made = applied(&service, &ctx, create("acme", "Robot made"))
            .await
            .unwrap();
        assert_eq!(made.creator, None);
        assert_eq!(members(&lake, made.project.id.as_str()).await, [""; 0]);
    }
    assert_eq!(projects(&lake).await.len(), 5);
}

#[sqlx::test(migrations = false)]
async fn only_organization_administrators_create(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let forbidden = |error: &Error| {
        matches!(
            error,
            Error::Forbidden {
                missing: Requirement::Grant(_)
            }
        )
    };
    refused(
        applied(&service, &http(&robot("member")), create("acme", "X")).await,
        forbidden,
    );
    // Another tenant's organization, a missing one, and one seen only
    // through a project membership answer alike.
    for (caller, organization) in [("rival", "acme"), ("rival", "nowhere"), ("p1admin", "acme")] {
        refused(
            applied(&service, &http(&robot(caller)), create(organization, "X")).await,
            |error| {
                matches!(
                    error,
                    Error::NotFound(Missing::Target(TargetLevel::Organization))
                )
            },
        );
    }
    assert_eq!(projects(&lake).await, ["p1", "p2", "r1"]);
    let log = lake.log().await;
    assert!(log.committed.is_empty(), "{:?}", log.committed);
    assert_eq!(log.denied.len(), 4, "every refusal is audited");
}

#[sqlx::test(migrations = false)]
async fn names_are_checked_and_dry_runs_write_nothing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let ctx = http(&alice());
    for name in ["", "   ", &"x".repeat(81)] {
        refused(
            applied(&service, &ctx, create("acme", name)).await,
            |error| {
                matches!(
                    error,
                    Error::Invalid(ValidationError::Field {
                        field: "display_name",
                        ..
                    })
                )
            },
        );
    }
    assert!(
        applied(&service, &ctx, create("acme", &"é".repeat(80)))
            .await
            .is_ok()
    );
    let planned = service
        .run(&ctx, create("acme", "Planned"), Mode::DryRun, None)
        .await;
    let Ok(Outcome::WouldApply(event)) = planned else {
        panic!("{planned:?}");
    };
    assert_eq!(
        serde_json::to_value(event.change()).unwrap(),
        json!({"after": {"organizationId": "acme", "corsOrigin": "http://localhost:3333",
                         "allowCredentials": true}})
    );
    let unknown = json!({"organization": "acme", "display_name": "X", "id": "custom1"});
    let decoded = service
        .run_named(&ctx, "project.create", unknown, Mode::Apply, None)
        .await;
    refused(decoded, |error| {
        matches!(error, Error::Invalid(ValidationError::Input(_)))
    });
    assert_eq!(projects(&lake).await.len(), 4, "only the 80-character name");
}

#[sqlx::test(migrations = false)]
async fn a_failed_membership_rolls_the_project_back(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    lake.fail_on("INSERT", "memberships").await;
    let failed = applied(&lake.service(), &http(&alice()), create("acme", "Doomed")).await;
    refused(failed, |error| matches!(error, Error::Store(_)));
    assert_eq!(projects(&lake).await, ["p1", "p2", "r1"]);
    assert!(
        lake.log().await.committed.is_empty(),
        "no applied audit row"
    );
}

#[sqlx::test(migrations = false)]
async fn another_tenant_cannot_see_a_new_project(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let made = applied(&service, &http(&alice()), create("acme", "Private"))
        .await
        .unwrap();
    let project = made.project.id.clone();
    let own = service
        .run(
            &http(&robot("ci")),
            Get {
                project: project.clone(),
            },
            Mode::Apply,
            None,
        )
        .await;
    assert!(matches!(own, Ok(Outcome::Applied(_))), "{own:?}");
    let foreign = service
        .run(&http(&robot("rival")), Get { project }, Mode::Apply, None)
        .await;
    refused(foreign, |error| {
        matches!(
            error,
            Error::NotFound(Missing::Target(TargetLevel::Project))
        )
    });
}
