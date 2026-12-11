//! `project.overview`: its counts agree with the lists they summarise, a
//! section shows only to a role that may run its list (roles and grants
//! from the role table and the catalog rows), a foreign project is not
//! found, and the read writes no audit row.

use liberty_core::ProjectId;
use liberty_manage::access_requests::{self as requests, RequestStatus};
use liberty_manage::invites::{self, InviteStatus};
use liberty_manage::projects::{Overview, ProjectOverview};
use liberty_manage::{
    Command, Error, Missing, Principal, ProjectRole, Service, TargetLevel, datasets, hooks,
    members, tokens,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{Lake, add_user, applied, mcp, project_member, refused};

/// `p1` gains a second dataset, two members, three invitations (one
/// pending), two access requests (one pending), two robots (and one of
/// `p2`) and two hooks (one disabled), with one queued message.
const WORLD: [&str; 8] = [
    "INSERT INTO datasets (project_id, name, acl_mode, created_by)
     VALUES ('p1', 'staging', 'public', 'seed')",
    "INSERT INTO users (user_id, email, name)
     SELECT id, id || '@example.test', id FROM unnest(ARRAY['ann', 'bob', 'cat']) id",
    "INSERT INTO memberships (project_id, user_id, role_name)
     VALUES ('p1', 'ann', 'administrator'), ('p1', 'bob', 'viewer')",
    "INSERT INTO invitations (invite_id, project_id, email, role_name, invited_by, code_sha256,
                              expires_at, accepted_at, revoked_at)
     VALUES ('i1', 'p1', 'x@example.test', 'viewer', 'ann', sha256('i1'), now() + interval '1 day', NULL, NULL),
            ('i2', 'p1', 'y@example.test', 'viewer', 'ann', sha256('i2'), now() + interval '1 day', now(), NULL),
            ('i3', 'p1', 'z@example.test', 'viewer', 'ann', sha256('i3'), now() + interval '1 day', NULL, now())",
    "INSERT INTO access_requests (request_id, project_id, requested_by, type, status, updated_by)
     VALUES ('q1', 'p1', 'cat', 'access', 'pending', 'cat'),
            ('q2', 'p1', 'bob', 'access', 'declined', 'ann')",
    "INSERT INTO robots (robot_id, label, token_sha256, created_by, managed_by_kind, managed_by_id)
     SELECT id, id, sha256(id::bytea), 'seed', 'project', project
     FROM (VALUES ('t1', 'p1'), ('t2', 'p1'), ('t3', 'p2')) AS r(id, project)",
    "INSERT INTO webhooks (webhook_id, project_id, dataset_name, name, url, http_method,
                           api_version, rule, created_by, is_disabled)
     VALUES ('h1', 'p1', '*', 'One', 'https://example.test/', 'POST', 'v1', '{\"on\": [\"create\"]}', 'seed', false),
            ('h2', 'p1', '*', 'Two', 'https://example.test/', 'POST', 'v1', '{\"on\": [\"create\"]}', 'seed', true)",
    "INSERT INTO webhook_messages (message_id, webhook_id, project_id, dataset_name, document_id,
                                   transaction_id, transaction_time, operation, payload, status)
     VALUES ('m1', 'h1', 'p1', 'production', 'd1', 't', now(), 'create', '{}', 'queued')",
];

/// The seeded store, with one person per built-in role of `p1` (named
/// after the role; a robot's roles are capped, `Role::robot_ceiling`) and
/// `rival`, administrator of `r1` only.
async fn lake(pool: PgPoolOptions, connect: PgConnectOptions) -> Lake {
    let mut principals: Vec<_> = ProjectRole::ALL
        .iter()
        .map(|role| (person(role.name()), project_member("p1", &[*role])))
        .collect();
    let rival = project_member("r1", &[ProjectRole::Administrator]);
    principals.push((person("rival"), rival));
    let lake = Lake::with_principals(pool, connect, &principals).await;
    for (principal, _) in &principals {
        let Principal::User(id) = principal else {
            unreachable!("people only")
        };
        add_user(&lake, id.as_ref(), &format!("{id}@example.test")).await;
    }
    for statement in WORLD {
        sqlx::query(statement).execute(lake.pool()).await.unwrap();
    }
    lake
}

fn person(id: &str) -> Principal {
    Principal::User(id.parse().unwrap())
}

fn p1() -> ProjectId {
    "p1".parse().unwrap()
}

async fn overview(service: &Service, who: &str) -> liberty_manage::Result<ProjectOverview> {
    let ctx = mcp(&person(who));
    applied(service, &ctx, Overview { project: p1() }, None).await
}

#[sqlx::test(migrations = false)]
async fn overview_counts_agree_with_the_lists(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = ProjectRole::Administrator.name();
    let ctx = mcp(&person(admin));
    let seen = overview(&service, admin).await.unwrap();

    let listed = datasets::List {
        project: p1(),
        after: None,
        limit: None,
    };
    let listed = applied(&service, &ctx, listed, None).await.unwrap();
    let datasets = seen.datasets.expect("an administrator lists datasets");
    assert_eq!(datasets.len(), listed.len());
    let storage = seen.storage.expect("project administrator sees totals");
    assert_eq!(usize::try_from(storage.datasets).unwrap(), listed.len());
    assert_eq!(storage.original_bytes, Some(0));
    assert!(
        datasets
            .iter()
            .all(|d| !d.documents.capped && d.head_seq.is_none())
    );

    let people = seen.members.expect("an administrator lists members");
    let listed = members::List {
        project: p1(),
        after: None,
        limit: None,
    };
    let direct = applied(&service, &ctx, listed, None).await.unwrap();
    assert_eq!(usize::try_from(people.direct).unwrap(), direct.len());
    let listed = invites::List {
        project: p1(),
        after: None,
        limit: None,
    };
    let invitations = applied(&service, &ctx, listed, None).await.unwrap();
    let pending = invitations
        .iter()
        .filter(|i| i.status == InviteStatus::Pending);
    assert_eq!(
        usize::try_from(people.pending_invitations).unwrap(),
        pending.count()
    );
    let listed = requests::List {
        project: p1(),
        after: None,
        limit: None,
    };
    let asked = applied(&service, &ctx, listed, None).await.unwrap();
    let pending = asked.iter().filter(|r| r.status == RequestStatus::Pending);
    assert_eq!(
        usize::try_from(people.pending_access_requests).unwrap(),
        pending.count()
    );

    let listed = tokens::List {
        project: p1(),
        after: None,
        limit: None,
    };
    let robots = applied(&service, &ctx, listed, None).await.unwrap();
    assert_eq!(
        seen.tokens.map(|n| usize::try_from(n).unwrap()),
        Some(robots.len())
    );

    let hooks_seen = seen.webhooks.expect("an administrator lists hooks");
    let listed = applied(&service, &ctx, hooks::List { project: p1() }, None)
        .await
        .unwrap();
    let live = listed.iter().filter(|hook| !hook.disabled).count();
    assert_eq!(usize::try_from(hooks_seen.live).unwrap(), live);
    assert_eq!(
        usize::try_from(hooks_seen.disabled).unwrap(),
        listed.len() - live
    );
    assert_eq!(
        (hooks_seen.pending.value, hooks_seen.pending.capped),
        (1, false)
    );
}

/// Whether a holder of `role` alone may run `C` on its project.
fn may<C: Command>(role: ProjectRole) -> bool {
    let grant = C::ENTRY
        .requires()
        .permission()
        .expect("a list names its grant");
    role.permissions().contains(grant)
}

#[sqlx::test(migrations = false)]
async fn a_section_shows_only_to_a_role_that_may_list_it(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let mut hidden = 0;
    for &role in ProjectRole::ALL {
        let seen = overview(&service, role.name()).await.unwrap();
        let people =
            may::<members::List>(role) && may::<invites::List>(role) && may::<requests::List>(role);
        let shown = [
            (seen.storage.is_some(), role == ProjectRole::Administrator),
            (seen.datasets.is_some(), may::<datasets::List>(role)),
            (seen.members.is_some(), people),
            (seen.tokens.is_some(), may::<tokens::List>(role)),
            (seen.webhooks.is_some(), may::<hooks::List>(role)),
        ];
        for (section, (is, should)) in shown.into_iter().enumerate() {
            assert_eq!(is, should, "{} section {section}", role.name());
            hidden += usize::from(!is);
        }
    }
    assert!(hidden > 0, "some built-in role lacks a section's grant");
}

#[sqlx::test(migrations = false)]
async fn a_foreign_project_is_not_found_and_no_read_is_audited(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    refused(overview(&service, "rival").await, |e| {
        matches!(e, Error::NotFound(Missing::Target(TargetLevel::Project)))
    });
    overview(&service, ProjectRole::Viewer.name())
        .await
        .unwrap();
    assert!(
        lake.log().await.committed.is_empty(),
        "a read writes no audit row"
    );
}
