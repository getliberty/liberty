//! Dry runs write nothing; destructive commands on the CLI and MCP need a
//! confirmation, bound to the row it was asked about.

use liberty_core::{OrganizationId, ProjectId};
use liberty_manage::{AuditOutcome, Confirm, Error, Mode, Outcome, ProjectRole, Subject};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{
    FakeDelete, FakeWrite, Lake, MCP, UnboundDelete, http, mcp, operator, project_member, robot,
};

#[sqlx::test(migrations = false)]
async fn dry_run_writes_nothing_and_returns_the_planned_audit_row(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let admin_of_p1 = project_member("p1", &[ProjectRole::Administrator]);
    let lake = Lake::new(pool, connect, &[("admin", admin_of_p1)]).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let planned = service
        .run(&admin, FakeWrite::on("p1"), Mode::DryRun, None)
        .await;
    let Ok(Outcome::WouldApply(event)) = planned else {
        panic!("{planned:?}");
    };
    assert_eq!(event.outcome(), AuditOutcome::Applied);
    assert_eq!(event.command().as_str(), "cors.add");
    assert_eq!(event.target(), &Subject::Project("p1".parse().unwrap()));
    assert_eq!(event.project().map(ProjectId::as_str), Some("p1"));
    assert_eq!(
        event.organization().map(OrganizationId::as_str),
        Some("acme")
    );
    assert_eq!(event.front_end(), MCP);
    assert_eq!(
        serde_json::to_value(event.change()).unwrap(),
        json!({"after": {"project": "p1", "role": "editor"}})
    );
    let planned = service
        .run(&admin, FakeDelete::of("p1", 7), Mode::DryRun, None)
        .await;
    assert!(
        matches!(planned, Ok(Outcome::WouldApply(_))),
        "no confirmation for a dry run: {planned:?}"
    );
    let log = lake.log().await;
    assert_eq!(log.calls, ["memberships", "memberships"]);
    assert!(log.committed.is_empty() && log.denied.is_empty() && log.origins.is_empty());
}

#[sqlx::test(migrations = false)]
async fn destructive_without_confirm_is_confirmation_required(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let admin_of_p1 = project_member("p1", &[ProjectRole::Administrator]);
    let lake = Lake::new(pool, connect, &[("admin", admin_of_p1)]).await;
    let service = lake.service();
    for ctx in [mcp(&robot("admin")), operator()] {
        let channel = ctx.channel();
        let unconfirmed = service
            .run(&ctx, FakeDelete::of("p1", 7), Mode::Apply, None)
            .await;
        let Err(Error::ConfirmationRequired(question)) = unconfirmed else {
            panic!("{channel}: {unconfirmed:?}");
        };
        assert_eq!(
            question.place.to_string(),
            "p1",
            "the person sees where the deleted id lives"
        );
        assert_eq!(
            question.subject.to_string(),
            "7",
            "the id to confirm is what the command deletes"
        );
        let wrong = Confirm::Typed("8".to_owned());
        let wrong = service
            .run(&ctx, FakeDelete::of("p1", 7), Mode::Apply, Some(&wrong))
            .await;
        assert!(
            matches!(wrong, Err(Error::ConfirmationRequired(_))),
            "{channel}: {wrong:?}"
        );
        let typed = Confirm::Typed("7".to_owned());
        let confirmed = service
            .run(&ctx, FakeDelete::of("p1", 7), Mode::Apply, Some(&typed))
            .await;
        assert_eq!(confirmed.unwrap(), Outcome::Applied(true), "{channel}");
    }
    // A destructive handler that does not bind a row identity cannot run on
    // generated front ends, whatever confirmation is supplied.
    let unbound = service
        .run(
            &operator(),
            UnboundDelete(FakeDelete::of("p1", 7)),
            Mode::Apply,
            Some(&Confirm::Typed("7".to_owned())),
        )
        .await;
    assert!(
        matches!(unbound, Err(Error::NotImplemented { .. })),
        "{unbound:?}"
    );
    let deleted = service
        .run(
            &http(&robot("admin")),
            FakeDelete::of("p1", 7),
            Mode::Apply,
            None,
        )
        .await;
    assert_eq!(
        deleted.unwrap(),
        Outcome::Applied(true),
        "Sanity's CLI asks the user itself"
    );
}

#[sqlx::test(migrations = false)]
async fn confirmation_binds_the_row_it_was_asked_about(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let admin_of_p1 = project_member("p1", &[ProjectRole::Administrator]);
    let lake = Lake::new(pool, connect, &[("admin", admin_of_p1)]).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let delete = || liberty_manage::datasets::Delete {
        project: "p1".parse().unwrap(),
        dataset: "production".parse().unwrap(),
    };
    let ask = async || match service.run(&admin, delete(), Mode::Apply, None).await {
        Err(Error::ConfirmationRequired(question)) => Confirm::Answered(question.answered()),
        other => panic!("{other:?}"),
    };
    let answer = ask().await;

    lake.recreate_dataset("p1", "production").await;
    let replayed = service
        .run(&admin, delete(), Mode::Apply, Some(&answer))
        .await;
    assert!(
        matches!(replayed, Err(Error::ConfirmationStale { .. })),
        "a confirmation of the old row: {replayed:?}"
    );
    assert_eq!(lake.live_datasets("p1", "production").await, 1, "kept");

    let current = ask().await;
    assert_ne!(current, answer, "the new row is another row");
    let deleted = service
        .run(&admin, delete(), Mode::Apply, Some(&current))
        .await;
    assert_eq!(
        deleted.unwrap(),
        Outcome::Applied(liberty_manage::datasets::Removal::Deleted)
    );
    assert_eq!(lake.live_datasets("p1", "production").await, 0);

    let again = service
        .run(&admin, delete(), Mode::Apply, Some(&current))
        .await;
    assert!(
        matches!(again, Err(Error::NotFound(_))),
        "a replay after the delete finds nothing: {again:?}"
    );
    assert_eq!(
        Error::ConfirmationStale {
            command: <liberty_manage::datasets::Delete as liberty_manage::Command>::ENTRY.name(),
            subject: Subject::Dataset("production".parse().unwrap()),
        }
        .http_status(),
        409
    );
}
