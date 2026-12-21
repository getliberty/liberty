//! The paths a `diff::` selector picks are charged as they are built: a
//! tuple nested in a tuple doubles them per level, whatever the documents
//! hold, so a short query could otherwise build millions for free.

use liberty_groq::{Error, LimitExceeded, MemorySource, Value};
use serde_json::{Value as Json, json};

use crate::harness::Run;

/// `(a, a).(a, a)…` with `levels` groups: 2^levels paths.
fn doubling(levels: usize) -> String {
    vec!["(a, a)"; levels].join(".")
}

fn run(query: &str, a: Json, b: Json, setup: Run) -> Result<Value, Error> {
    let run = setup.param("a", a).param("b", b);
    run.value(query, &MemorySource::default())
}

fn steps(max_steps: u64) -> Run {
    let mut setup = Run::default();
    setup.cx.limits.max_steps = max_steps;
    setup
}

/// `changedOnly` never compared per path, and `changedAny` stops before
/// comparing when the sides select different numbers of paths: building
/// them must pay on its own.
#[test]
fn doubling_selectors_count_against_the_step_limit() {
    let paths = doubling(16);
    let queries = [
        format!("diff::changedOnly($a, $b, {paths})"),
        format!("diff::changedAny($a, $b, ({paths}, items[]))"),
    ];
    for query in queries {
        let outcome = run(
            &query,
            json!({"items": [1]}),
            json!({"items": [1, 2]}),
            steps(10_000),
        );
        assert!(
            matches!(outcome, Err(Error::Limit(LimitExceeded::Steps { .. }))),
            "{query}: {outcome:?}"
        );
    }
}

#[test]
fn the_paths_a_selector_holds_count_as_memory() {
    let mut setup = Run::default();
    setup.cx.limits.memory.output = 1 << 20;
    let query = format!("diff::changedOnly($a, $b, {})", doubling(16));
    let outcome = run(&query, json!({}), json!({}), setup);
    assert!(
        matches!(
            outcome,
            Err(Error::Limit(LimitExceeded::OutputBytes { .. }))
        ),
        "{outcome:?}"
    );
}

/// What a call held is released with it: many calls fit where one does.
#[test]
fn a_call_releases_the_paths_it_held() {
    let mut setup = Run::default();
    setup.cx.limits.memory.output = 200_000;
    let query = "count($a[diff::changedOnly(@, @, items[].v)])";
    let element = json!({"items": vec![json!({"v": 1}); 200]});
    let outcome = run(query, json!(vec![element; 200]), json!(null), setup);
    assert_eq!(outcome.unwrap(), Value::from(200.0));
}
