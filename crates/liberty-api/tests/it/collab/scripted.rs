//! Fixed sessions: the two-tab report (BUG-TWO-TABS) and a three-client
//! script through every edit kind, every write path, in-flight writes,
//! a stale `ifRevisionID`, publish and discard.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::client::Listen;
use super::edits::Edit;
use super::servers::{self, Cache};
use super::steps::{Session, Step, Via};
use crate::data::lake::{server, store};

/// A published author as the seed has it (fields sorting after `_rev`:
/// a patch diffed over a body with `_rev` names them wrongly on a client).
const AUTHOR: &str = r#"{"_id":"author-16","_type":"author","name":"Ada Lovelace",
    "role":"editor","bio":"Analyst","address":{"_type":"address","city":"London"},
    "tags":[{"_key":"t1","_type":"tag","label":"math"}]}"#;

fn edit(client: usize, edit: Edit, via: Via) -> Step {
    Step::Edit { client, edit, via }
}

fn name(client: usize, text: &str) -> Step {
    edit(client, Edit::Name(text.to_owned()), Via::Mutate)
}

/// The owner's report: tab 0 types into an author, tab 1 only watches.
/// Tab 1's copy (its HEAD and form) must follow every keystroke exactly.
#[sqlx::test]
async fn a_second_tab_follows_every_keystroke(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[AUTHOR]).await).await;
    let mut session = Session::open(&server, "author-16", 2, Listen::Pair).await;
    let mut steps = Vec::new();
    for typed in ["Ada K", "Ada Ki", "Ada Kin"] {
        steps.extend([name(0, typed), Step::Settle]);
    }
    steps.extend([
        edit(0, Edit::Role(Some("writer".to_owned())), Via::Mutate),
        Step::Settle,
        name(1, "Ada (tab 1)"),
        Step::Settle,
    ]);
    session.run(&steps).await.unwrap();
}

/// The first edit of a published document creates its draft and patches
/// it in one transaction: the logged `createIfNotExists` is the draft as
/// created, so replaying the event's mutations (Studio's fallback) does
/// not apply the `inc` twice (found by `random_sessions_converge`).
#[sqlx::test]
async fn a_draft_created_and_patched_at_once_replays(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[AUTHOR]).await).await;
    let mut session = Session::open(&server, "author-16", 2, Listen::Pair).await;
    let steps = [edit(0, Edit::Count(-1), Via::Mutate), Step::Settle];
    session.run(&steps).await.unwrap();
}

/// Three clients editing one pair in turns and at once (writes between
/// settles are in flight together), publishing and discarding between.
#[sqlx::test]
async fn three_clients_converge_through_edits_publish_and_discard(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[AUTHOR]).await).await;
    let mut session = Session::open(&server, "author-16", 3, Listen::Pair).await;
    session.run(&three_client_steps()).await.unwrap();
}

/// The three-client script for listeners that need bodies (`result` and
/// `previous`, with and without a `_type` filter), against a warm body
/// cache (rolled forward) and a cold one (read through the store and
/// rolled back): every event's `result` is the stored document at
/// `resultRev` and its `previous` the client's copy before it.
#[sqlx::test]
async fn listeners_with_bodies_get_the_stored_result_and_previous(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect, &[AUTHOR]).await;
    let warm = servers::server(store.clone(), Cache::Warm).await;
    let cold = servers::server(store, Cache::Cold).await;
    for listen in [Listen::Bodies, Listen::BodiesOfType] {
        for server in [&warm, &cold] {
            let mut session = Session::open(server, "author-16", 3, listen).await;
            let steps = three_client_steps();
            let run = session.run(&steps).await;
            run.unwrap_or_else(|error| panic!("{listen:?}: {error}"));
        }
    }
}

fn three_client_steps() -> Vec<Step> {
    vec![
        edit(0, Edit::City("Zürich 🏔".to_owned()), Via::Mutate),
        edit(1, Edit::AddTag("日本語".to_owned()), Via::Action),
        edit(2, Edit::Count(3), Via::Mutate),
        Step::Settle,
        edit(
            1,
            Edit::RenameTag(1, "ñandú".to_owned()),
            Via::MutateIfRevision,
        ),
        Step::Settle,
        // Client 2 writes on a copy client 0's edit has made stale.
        edit(0, Edit::Friend(Some(7)), Via::Mutate),
        edit(2, Edit::Role(None), Via::MutateIfRevision),
        Step::Settle,
        edit(2, Edit::RemoveTag(0), Via::Action),
        edit(0, Edit::Count(-1), Via::Action),
        Step::Publish { client: 1 },
        Step::Settle,
        name(2, "Grace \u{1F469}\u{200D}\u{1F4BB} Hopper"),
        edit(0, Edit::AddTag("emoji 🎉".to_owned()), Via::Mutate),
        Step::Settle,
        Step::Discard { client: 0 },
        Step::Settle,
        edit(1, Edit::Friend(None), Via::Action),
        Step::Settle,
        Step::Publish { client: 2 },
        Step::Settle,
    ]
}
