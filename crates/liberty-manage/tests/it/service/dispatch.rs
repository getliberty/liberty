//! Running commands by catalog name, and how refusals answer over HTTP.

use liberty_manage::{
    Channel, Confirm, Error, FrontEnd, Missing, Mode, ProjectRole, Requirement, TargetLevel,
    ValidationError, catalog,
};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{CORS_CREATE, Lake, MCP, SECRET, http, mcp, operator, project_member, robot};

#[sqlx::test(migrations = false)]
async fn run_named_rejects_unknown_fields(pool: PgPoolOptions, connect: PgConnectOptions) {
    let admin_of_p1 = project_member("p1", &[ProjectRole::Administrator]);
    let lake = Lake::new(pool, connect, &[("admin", admin_of_p1)]).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let refused = service
        .run_named(
            &admin,
            "hook.create",
            json!({"project": "p1", "sneaky": true}),
            Mode::Apply,
            None,
        )
        .await;
    assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
    assert_eq!(refused.unwrap_err().http_status(), 400);
    let unknown = service
        .run_named(&admin, "hook.fly", json!({}), Mode::Apply, None)
        .await;
    assert!(
        matches!(unknown, Err(Error::UnknownCommand { .. })),
        "{unknown:?}"
    );
    let pending = service
        .run_named(
            &admin,
            "hook.messages",
            json!({"project": "p1", "hook": "h1"}),
            Mode::Apply,
            None,
        )
        .await;
    assert!(
        matches!(pending, Err(Error::NotFound(_))),
        "dispatched to the handler, which finds no hook h1: {pending:?}"
    );
}

#[sqlx::test(migrations = false)]
async fn input_errors_never_echo_the_value(pool: PgPoolOptions, connect: PgConnectOptions) {
    let admin_of_p1 = project_member("p1", &[ProjectRole::Administrator]);
    let lake = Lake::new(pool, connect, &[("admin", admin_of_p1)]).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    for (input, names) in [
        (
            json!({"project": "p1", "id": SECRET}),
            "at id: invalid type; expected",
        ),
        (
            json!({"project": SECRET, "id": 7}),
            "at project: invalid value",
        ),
        (
            json!({"project": "p1", "id": 7, SECRET: 1}),
            "unknown field; expected",
        ),
        (json!({"id": 7}), "missing field `project`"),
    ] {
        let refused = service
            .run_named(
                &admin,
                "cors.delete",
                input,
                Mode::Apply,
                Some(&Confirm::Typed("7".to_owned())),
            )
            .await;
        let Err(Error::Invalid(ValidationError::Input(error))) = refused else {
            panic!("{refused:?}");
        };
        let text = error.to_string();
        assert!(!text.contains("olsk"), "{text}");
        assert!(!format!("{error:?}").contains("olsk"), "{error:?}");
        assert!(text.contains(names), "{text} should name {names:?}");
    }
    let log = lake.log().await;
    assert!(
        log.calls.is_empty() && log.denied.is_empty(),
        "decoding precedes scope: a refused input reaches no store and is not audited"
    );
}

#[sqlx::test(migrations = false)]
async fn cli_only_command_is_refused_over_mcp_and_http(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect, &[]).await;
    let service = lake.service();
    let prune = json!({"retentionDays": 365});
    for ctx in [mcp(&robot("ops")), http(&robot("ops"))] {
        let refused = service
            .run_named(&ctx, "audit.prune", prune.clone(), Mode::Apply, None)
            .await;
        assert!(
            matches!(refused, Err(Error::NotOffered { .. })),
            "{refused:?}"
        );
    }
    let log = lake.log().await;
    assert!(
        log.calls.is_empty() && log.denied.is_empty(),
        "a command not offered reaches no store"
    );
    let on_cli = service
        .run_named(
            &operator(),
            "audit.prune",
            prune,
            Mode::Apply,
            Some(&Confirm::Typed("instance".to_owned())),
        )
        .await;
    // An empty log has nothing older than a year: the call runs, and
    // deletes nothing.
    let Ok(liberty_manage::Outcome::Applied(pruned)) = on_cli else {
        panic!("applied: {on_cli:?}");
    };
    assert_eq!(pruned["pruned"], 0, "{pruned}");
    assert_eq!(pruned["more"], false, "{pruned}");
}

#[test]
fn missing_permission_is_401_naming_the_grant() {
    let missing = Error::Forbidden {
        missing: Requirement::Grant(CORS_CREATE),
    };
    assert_eq!(missing.http_status(), 401);
    assert_eq!(
        missing.to_string(),
        "User must have grant sanity.project.cors/create to perform this operation"
    );
}

#[sqlx::test(migrations = false)]
async fn the_local_operator_is_only_on_the_cli_and_holds_every_grant(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    assert_eq!(operator().channel(), Channel::Generated(FrontEnd::Cli));
    assert_eq!(mcp(&robot("r")).channel(), MCP);
    assert_eq!(http(&robot("r")).channel(), Channel::Http);
    let lake = Lake::new(pool, connect, &[]).await;
    let service = lake.service();
    let input = json!({"project": "p1", "hook": "h1"});
    let on_cli = service
        .run_named(&operator(), "hook.messages", input, Mode::Apply, None)
        .await;
    assert!(matches!(on_cli, Err(Error::NotFound(_))), "{on_cli:?}");
    let log = lake.log().await;
    assert_eq!(
        log.calls,
        Vec::<&str>::new(),
        "the operator has no memberships to read"
    );
    assert_eq!(log.committed, [], "a failed read commits nothing");
}

#[test]
fn http_serves_sanity_routes_and_liberty_pages_only() {
    let served = |name: &str| {
        catalog()
            .iter()
            .find(|entry| entry.name().as_str() == name)
            .unwrap()
            .served_over_http()
    };
    assert!(served("cors.add") && served("invite.accept") && served("alias.list"));
    assert!(!served("audit.prune") && !served("invite.reissue") && !served("key.list"));
}

#[sqlx::test(migrations = false)]
async fn organization_discovery_requires_a_direct_read_grant(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use liberty_manage::{Memberships, OrganizationMembership, OrganizationRole, Outcome};

    let mut member = project_member("p1", &[ProjectRole::Administrator]);
    member.organizations.push(OrganizationMembership {
        organization: "rival".parse().unwrap(),
        roles: vec![OrganizationRole::Member],
    });
    let visible = Memberships {
        instance_admin: true,
        ..member.clone()
    };
    let lake = Lake::new(pool, connect, &[("member", member), ("visible", visible)]).await;
    let service = lake.service();
    let rival = json!({"id":"rival","name":"Rival","slug":null});
    for caller in ["member", "visible"] {
        let ctx = mcp(&robot(caller));
        let run = async |name: &str, input| {
            service
                .run_named(&ctx, name, input, Mode::Apply, None)
                .await
        };
        let listed = run("org.list", json!({"limit":1})).await.unwrap();
        assert_eq!(listed, Outcome::Applied(json!([rival])));
        let got = run("org.get", json!({"organization":"rival"}))
            .await
            .unwrap();
        assert_eq!(got, Outcome::Applied(rival.clone()));
        let denied = run("org.get", json!({"organization":"acme"})).await;
        if caller == "member" {
            assert!(
                matches!(
                    denied,
                    Err(Error::NotFound(Missing::Target(TargetLevel::Organization)))
                ),
                "{denied:?}"
            );
        } else {
            assert!(matches!(denied, Err(Error::Forbidden { .. })), "{denied:?}");
        }
    }
}

#[sqlx::test(migrations = false)]
async fn organization_pages_use_an_exclusive_id_cursor(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use crate::fake::organization_admin;
    use liberty_manage::Outcome;

    let mut both = organization_admin("acme");
    both.organizations
        .extend(organization_admin("rival").organizations);
    let lake = Lake::new(pool, connect, &[("both", both)]).await;
    let service = lake.service();
    let ctx = mcp(&robot("both"));
    let acme = json!({"id":"acme","name":"Acme","slug":null});
    let rival = json!({"id":"rival","name":"Rival","slug":null});
    let zero = service
        .run_named(&ctx, "org.list", json!({"limit":0}), Mode::Apply, None)
        .await;
    assert!(matches!(zero, Err(Error::Invalid(_))), "{zero:?}");
    for (input, expected) in [
        (json!({}), json!([acme, rival])),
        (json!({"limit":1}), json!([acme])),
        (json!({"after":"acme","limit":1}), json!([rival])),
        (json!({"after":"rival"}), json!([])),
    ] {
        let page = service
            .run_named(&ctx, "org.list", input, Mode::Apply, None)
            .await
            .unwrap();
        assert_eq!(page, Outcome::Applied(expected));
    }
}
