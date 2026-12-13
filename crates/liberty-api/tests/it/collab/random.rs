//! Seeded random sessions: 3-4 clients, every edit kind and write path,
//! unicode text, key-less array items, publish and discard, settles at
//! random points (so writes are in flight together), each listening as
//! Studio does or with bodies (and a filter), against a warm or a cold
//! body cache. A failing session is shrunk (proptest's value tree, driven
//! here because each case runs against the server) to a minimal one,
//! printed with its error; shrinking stops after [`SHRINK_RUNS`] runs or
//! [`SHRINK_TIME`] and prints the smallest failing session found.
//!
//! CI runs [`CASES`] cases from [`SEED`]. A longer run:
//! `LIBERTY_COLLAB_CASES=500 LIBERTY_COLLAB_SEED=<u64> cargo nextest run
//! -p liberty-api -E 'test(random_sessions_converge)'`.

use std::time::{Duration, Instant};

use liberty_testkit::TestServer;
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::client::Listen;
use super::edits::Edit;
use super::servers::{Cache, server};
use super::steps::{Session, Step, Via};
use crate::data::lake::{ADMIN, HOST, store};

/// Cases per CI run.
const CASES: u32 = 12;
/// The CI seed.
const SEED: u64 = 0x5EED_C011_AB0A;
/// At most this many sessions are run to shrink a failing one...
const SHRINK_RUNS: usize = 256;
/// ...and for at most this long.
const SHRINK_TIME: Duration = Duration::from_secs(60);

/// A session: its client count, how they listen, the body cache, its steps.
type Case = (usize, Listen, Cache, Vec<Step>);

fn text() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9 éøßñ日本語🎉\u{200D}-]{0,10}"
}

fn edit() -> impl Strategy<Value = Edit> {
    prop_oneof![
        3 => text().prop_map(Edit::Name),
        1 => proptest::option::of(text()).prop_map(Edit::Role),
        1 => text().prop_map(Edit::City),
        1 => (-5i64..=5).prop_map(Edit::Count),
        1 => text().prop_map(Edit::AddTag),
        1 => text().prop_map(Edit::AddTagWithoutKey),
        1 => any::<usize>().prop_map(Edit::RemoveTag),
        1 => (any::<usize>(), text()).prop_map(|(at, label)| Edit::RenameTag(at, label)),
        1 => proptest::option::of(0u8..4).prop_map(Edit::Friend),
    ]
}

fn step() -> impl Strategy<Value = Step> {
    let via = prop_oneof![
        Just(Via::Mutate),
        Just(Via::MutateIfRevision),
        Just(Via::Action)
    ];
    prop_oneof![
        8 => (0usize..4, edit(), via).prop_map(|(client, edit, via)| Step::Edit { client, edit, via }),
        1 => (0usize..4).prop_map(|client| Step::Publish { client }),
        1 => (0usize..4).prop_map(|client| Step::Discard { client }),
        3 => Just(Step::Settle),
    ]
}

fn case() -> impl Strategy<Value = Case> {
    let listen = prop_oneof![
        2 => Just(Listen::Pair),
        1 => Just(Listen::Bodies),
        1 => Just(Listen::BodiesOfType),
    ];
    let cache = prop_oneof![Just(Cache::Warm), Just(Cache::Cold)];
    (
        3usize..=4,
        listen,
        cache,
        proptest::collection::vec(step(), 1..20),
    )
}

fn setting(name: &str, default: u64) -> u64 {
    std::env::var(name).map_or(default, |text| {
        text.parse()
            .unwrap_or_else(|error| panic!("{name}={text}: not a number: {error}"))
    })
}

/// The two servers, over one store: one per [`Cache`].
struct Servers {
    warm: TestServer,
    cold: TestServer,
    runs: usize,
}

#[sqlx::test]
async fn random_sessions_converge(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect, &[]).await;
    let mut servers = Servers {
        warm: server(store.clone(), Cache::Warm).await,
        cold: server(store, Cache::Cold).await,
        runs: 0,
    };
    let cases = setting("LIBERTY_COLLAB_CASES", CASES.into());
    let seed = setting("LIBERTY_COLLAB_SEED", SEED);
    let mut bytes = [0u8; 32];
    bytes[..8].copy_from_slice(&seed.to_le_bytes());
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &bytes);
    let mut runner = TestRunner::new_with_rng(Config::default(), rng);
    for _ in 0..cases {
        let mut tree = case().new_tree(&mut runner).unwrap();
        let Err(error) = servers.run(&tree.current()).await else {
            continue;
        };
        let (minimal, error, how) = servers.shrink(&mut tree, error).await;
        panic!("seed {seed}: a session diverged; {how} session {minimal:#?}\n{error}");
    }
}

impl Servers {
    /// Runs `case` on a fresh pair: a published author, then the session.
    async fn run(&mut self, (clients, listen, cache, steps): &Case) -> Result<(), String> {
        self.runs += 1;
        let server = match cache {
            Cache::Warm => &self.warm,
            Cache::Cold => &self.cold,
        };
        let id = format!("author-r{}", self.runs);
        let create = json!({"mutations": [{"create": {"_id": id, "_type": "author",
            "name": "Seed", "tags": [{"_key": "t0", "_type": "tag", "label": "first"}]}}]});
        let path = "/v2025-02-19/data/mutate/d1";
        let response = server
            .send("POST", HOST, path, &[ADMIN], &create.to_string())
            .await;
        assert_eq!(response.status, http::StatusCode::OK, "{}", response.json());
        let steps: Vec<Step> = steps.iter().map(|step| bounded(step, *clients)).collect();
        let mut session = Session::open(server, &id, *clients, *listen).await;
        session.run(&steps).await
    }

    /// Proptest's shrinking loop: simplify while the case fails, complicate
    /// back when a simplification passes; the last failing case is minimal.
    /// Past [`SHRINK_RUNS`] runs or [`SHRINK_TIME`] it stops with the
    /// smallest failing case so far. Returns it, its error, and whether it
    /// is `"minimal"` or the `"smallest found (shrinking capped)"`.
    async fn shrink(
        &mut self,
        tree: &mut impl ValueTree<Value = Case>,
        error: String,
    ) -> (Case, String, &'static str) {
        let (mut minimal, mut last) = (tree.current(), error);
        let (started, mut failing) = (Instant::now(), true);
        for _ in 0..SHRINK_RUNS {
            if started.elapsed() > SHRINK_TIME {
                break;
            }
            let moved = if failing {
                tree.simplify()
            } else {
                tree.complicate()
            };
            if !moved {
                return (minimal, last, "minimal");
            }
            match self.run(&tree.current()).await {
                Ok(()) => failing = false,
                Err(error) => {
                    (minimal, last, failing) = (tree.current(), error, true);
                }
            }
        }
        (minimal, last, "smallest found (shrinking capped)")
    }
}

/// `step` with its client index taken modulo `clients`.
fn bounded(step: &Step, clients: usize) -> Step {
    let mut step = step.clone();
    if let Step::Edit { client, .. } | Step::Publish { client } | Step::Discard { client } =
        &mut step
    {
        *client %= clients;
    }
    step
}
