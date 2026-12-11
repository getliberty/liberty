//! `principal.me`: the caller's own roles, the roles its ceiling lets it
//! assign and the console reads it may run, from the same rules the role
//! changes and the pipeline apply; never on the local CLI, which has no
//! principal.

use liberty_manage::{
    Error, Memberships, OrganizationMembership, OrganizationRole, Principal, ProjectMembership,
    ProjectRole, me,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{Lake, applied, mcp, operator, refused};

fn user(id: &str) -> Principal {
    Principal::User(id.parse().unwrap())
}

/// Every project read, in catalog order.
const PROJECT_READS: [&str; 17] = [
    "groq.explain",
    "project.get",
    "project.overview",
    "project.usage",
    "dataset.list",
    "dataset.mirror.status",
    "schema.list",
    "schema.get",
    "cors.list",
    "token.list",
    "role.list",
    "member.list",
    "invite.list",
    "access_request.list",
    "hook.list",
    "hook.messages",
    "hook.attempts",
];

/// Every console write of a project, in catalog order.
const PROJECT_WRITES: [&str; 22] = [
    "project.update",
    "project.content_policy.set",
    "project.delete",
    "dataset.create",
    "dataset.fork",
    "dataset.edit",
    "dataset.delete",
    "dataset.mirror.promote",
    "cors.add",
    "cors.delete",
    "token.create",
    "token.delete",
    "member.set_role",
    "member.remove",
    "invite.create",
    "invite.reissue",
    "invite.revoke",
    "access_request.approve",
    "access_request.decline",
    "hook.create",
    "hook.update",
    "hook.delete",
];

/// `ann` administers `acme` and develops `p1`; `bob` is a plain member of
/// `acme` and a viewer of `r1` (another organization's project).
async fn lake(pool: PgPoolOptions, connect: PgConnectOptions) -> Lake {
    let ann = Memberships {
        organizations: vec![OrganizationMembership {
            organization: "acme".parse().unwrap(),
            roles: vec![OrganizationRole::Administrator],
        }],
        projects: vec![ProjectMembership {
            project: "p1".parse().unwrap(),
            roles: vec![ProjectRole::Developer],
        }],
        instance_admin: true,
    };
    let bob = Memberships {
        organizations: vec![OrganizationMembership {
            organization: "acme".parse().unwrap(),
            roles: vec![OrganizationRole::Member],
        }],
        projects: vec![ProjectMembership {
            project: "r1".parse().unwrap(),
            roles: vec![ProjectRole::Viewer],
        }],
        instance_admin: false,
    };
    Lake::with_principals(pool, connect, &[(user("ann"), ann), (user("bob"), bob)]).await
}

#[sqlx::test(migrations = false)]
async fn me_answers_roles_and_what_the_ceiling_assigns(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let ann = applied(&service, &mcp(&user("ann")), me::Get {}, None).await;
    assert_eq!(
        serde_json::to_value(ann.unwrap()).unwrap(),
        serde_json::json!({
            "kind": "user",
            "id": "ann",
            "instanceAdmin": true,
            "organizations": [{
                "organization": "acme",
                "roles": ["administrator"],
                "assignableRoles": ["administrator", "member"],
                "reads": ["org.get", "org_member.list"],
                // An organization administrator manages every project's
                // members, but reads no project's datasets or CORS
                // origins without a project role.
                "projectReads": ["project.get", "project.overview", "member.list", "invite.list", "access_request.list"],
                "writes": ["org.update", "org.delete", "org_member.set_role", "org_member.remove", "project.create"],
                "projectWrites": [
                    "member.set_role",
                    "member.remove",
                    "invite.create",
                    "invite.reissue",
                    "invite.revoke",
                    "access_request.approve",
                    "access_request.decline",
                ],
            }],
            // A developer never assigns administrator, whatever its
            // organization role adds on the project.
            "projects": [{
                "project": "p1",
                "roles": ["developer"],
                "assignableRoles": ["developer", "editor", "contributor", "viewer"],
                "reads": PROJECT_READS.into_iter().filter(|cmd| *cmd != "project.usage").collect::<Vec<_>>(),
                "writes": PROJECT_WRITES.into_iter().filter(|&cmd| cmd != "project.delete").collect::<Vec<_>>(),
            }],
            "readRequirements": requirements(),
            "writeRequirements": write_requirements(),
        })
    );
    let bob = applied(&service, &mcp(&user("bob")), me::Get {}, None).await;
    assert_eq!(
        serde_json::to_value(bob.unwrap()).unwrap(),
        serde_json::json!({
            "kind": "user",
            "id": "bob",
            "instanceAdmin": false,
            "organizations": [{
                "organization": "acme",
                "roles": ["member"],
                // The ceiling alone: the grant to change members is a
                // separate check, which a plain member fails.
                "assignableRoles": ["member"],
                "reads": ["org.get"],
                // A plain member sees a project only through membership.
                "projectReads": [],
                "writes": [],
                "projectWrites": [],
            }],
            // Instance administration and infrastructure stay out of reach.
            "projects": [{
                "project": "r1",
                "roles": ["viewer"],
                // The ceiling compares data-plane tiers too: a viewer gives
                // no editor; a contributor's tier is a viewer's.
                "assignableRoles": ["contributor", "viewer"],
                "reads": ["groq.explain", "project.get", "project.overview", "dataset.list", "dataset.mirror.status", "role.list", "member.list", "invite.list", "access_request.list"],
                "writes": [],
            }],
            "readRequirements": requirements(),
            "writeRequirements": write_requirements(),
        })
    );
    assert!(
        lake.log().await.committed.is_empty(),
        "a read audits nothing"
    );
}

/// The least role per console read: the same for every caller.
fn requirements() -> serde_json::Value {
    let needs = |level: &str, role: &str| serde_json::json!({"level": level, "role": role});
    let reads = [
        ("groq.explain", needs("project", "viewer")),
        ("org.get", needs("organization", "member")),
        ("org_member.list", needs("organization", "administrator")),
    ]
    .into_iter()
    .chain(
        PROJECT_READS
            .into_iter()
            .filter(|&cmd| cmd != "groq.explain")
            .map(|command| {
                let role = match command {
                    "project.get"
                    | "project.overview"
                    | "dataset.list"
                    | "dataset.mirror.status"
                    | "role.list"
                    | "member.list"
                    | "invite.list"
                    | "access_request.list" => "viewer",
                    "project.usage" => "administrator",
                    _ => "developer",
                };
                (command, needs("project", role))
            }),
    );
    reads
        .map(|(command, needs)| serde_json::json!({"command": command, "needs": needs}))
        .collect()
}

/// The least role per console write: the same for every caller.
fn write_requirements() -> serde_json::Value {
    let needs = |level: &str, role: &str| serde_json::json!({"level": level, "role": role});
    let writes = [
        ("org.update", needs("organization", "administrator")),
        ("org.delete", needs("organization", "administrator")),
        (
            "org_member.set_role",
            needs("organization", "administrator"),
        ),
        ("org_member.remove", needs("organization", "administrator")),
        ("project.create", needs("organization", "administrator")),
    ]
    .into_iter()
    .chain(PROJECT_WRITES.map(|command| {
        let role = match command {
            "project.delete" | "member.remove" => "administrator",
            _ => "developer",
        };
        (command, needs("project", role))
    }));
    writes
        .map(|(command, needs)| serde_json::json!({"command": command, "needs": needs}))
        .collect()
}

#[sqlx::test(migrations = false)]
async fn me_is_not_offered_to_the_local_operator(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let refused_here = applied(&service, &operator(), me::Get {}, None).await;
    refused(refused_here, |error| {
        matches!(error, Error::NotOffered { .. })
    });
}
