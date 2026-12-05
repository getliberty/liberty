//! Comparing or hashing text inside a per-element operation is charged by
//! the bytes it reads, not by the element (review C2): a parameter used N
//! times is one allocation, but every comparison still reads all of it.
//! The probe is the reviewer's: one 1 MiB `$s` referenced many times.

use std::sync::Arc;
use std::time::{Duration, Instant};

use liberty_groq::{Deadline, Error, LimitExceeded, MemorySource, Value};
use serde_json::json;

use crate::harness::Run;

const MIB: usize = 1 << 20;

/// A deadline at a moment in time.
struct At(Instant);

impl Deadline for At {
    fn expired(&self) -> bool {
        Instant::now() >= self.0
    }
}

/// Bytes of the attribute key a query names in the attribute-access probe.
const KEY: usize = 64 * 1024;

/// Every per-element operation that compares or hashes text, over `n`
/// references to `$s`, each paying its comparisons as it runs. `$t`
/// differs from `$s` in its last byte only, so a comparison of the two
/// reads both whole.
fn per_element(n: usize) -> Vec<String> {
    let refs = vec!["$s"; n].join(", ");
    vec![
        format!("$t in [{refs}]"),
        format!("array::unique([{refs}])"),
        format!("array::intersects([{refs}], [$t])"),
        format!("[{refs}] | order(@)"),
        format!("[{refs}][@ in $s..$t]"),
        format!("[{refs}][length(@) > 0]"),
        format!("[{refs}][@ in path('a.*.b')]"),
    ]
}

/// Key lookups charged by the key's bytes before they hash it: a deref by
/// a 1 MiB `_ref`, splatting `$o` (one 1 MiB key), and an attribute named
/// by a long key. A small map or an empty source may skip the hash, so
/// these are checked against the step limit only: the charge is an upper
/// bound, paid before the lookup.
fn lookups(n: usize) -> Vec<String> {
    let refs = vec!["$s"; n].join(", ");
    let objects = vec!["$o"; n].join(", ");
    let key = "k".repeat(KEY);
    vec![
        format!("[{refs}][({{'_ref': @}})-> != null]"),
        format!("[{objects}][{{...@}} != null]"),
        format!("[{objects}][@['{key}'] != null]"),
    ]
}

/// Elements of the shared array `$a` and attributes of the shared object
/// `$m` the walk probes copy or scan.
const WALKED: usize = 64 * 1024;

/// Operators that copy or scan every element of a shared array or object,
/// a step each before they run (or as they run, for a streamed slice):
/// splats, slices, the ids of `references()`, and an array pattern or
/// subject of `match`. Checked against the step limit.
fn walks(n: usize) -> Vec<String> {
    let arrays = vec!["$a"; n].join(", ");
    let objects = vec!["$m"; n].join(", ");
    vec![
        format!("[{arrays}][[...@] != null]"),
        format!("[{objects}][{{...@}} != null]"),
        format!("[{arrays}][@[0..{WALKED}] != null]"),
        format!("[{arrays}][@[1..-1] != null]"),
        format!("[{arrays}][references(@)]"),
        format!("[{arrays}][references('x')]"),
        format!("[{arrays}]['x' match @]"),
        format!("[{arrays}][@ match 'x']"),
    ]
}

/// `diff::changedAny` charges its deep comparison before it runs (the walk
/// cannot stop mid-way): strings and keys by their bytes.
fn diff(n: usize) -> String {
    let refs = vec!["$s"; n].join(", ");
    format!("diff::changedAny({{'a': [{refs}]}}, {{'a': [{refs}]}}, a)")
}

/// Evaluates `query` with the probe's parameters bound.
fn run(query: &str, setup: Run) -> Result<Value, Error> {
    let attributes: serde_json::Map<String, serde_json::Value> =
        (0..WALKED).map(|i| (format!("k{i}"), json!(i))).collect();
    setup
        .param("s", json!("x".repeat(MIB)))
        .param("t", json!(format!("{}y", "x".repeat(MIB - 1))))
        .param("o", json!({ "x".repeat(MIB): 1 }))
        .param("a", json!((0..WALKED).collect::<Vec<usize>>()))
        .param("m", serde_json::Value::Object(attributes))
        .value(query, &MemorySource::default())
}

/// An outcome without its (megabyte) value, for a failure message.
fn brief(outcome: &Result<Value, Error>) -> String {
    match outcome {
        Ok(_) => "a value".to_owned(),
        Err(error) => format!("{error:?}"),
    }
}

/// What a query does to its elements (the text after its long list of
/// references), for a failure message.
fn tail(query: &str) -> &str {
    let start = query.rfind(", $").map_or(0, |at| at + 2);
    &query[start..]
}

#[test]
fn shared_text_is_charged_by_the_bytes_compared() {
    let mut wrong = Vec::new();
    for query in per_element(1_000)
        .into_iter()
        .chain(lookups(1_000))
        .chain(walks(1_000))
        .chain([diff(1_000)])
    {
        let mut setup = Run::default();
        setup.cx.limits.max_steps = 100_000;
        let outcome = run(&query, setup);
        if !matches!(outcome, Err(Error::Limit(LimitExceeded::Steps { .. }))) {
            wrong.push(format!("{}: {}", tail(&query), brief(&outcome)));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Under the default step limit the same work stops at the deadline, with
/// at most one comparison past it: each element pays before it compares.
/// Unbounded, the 10,000 comparisons of 1 MiB take tens of seconds.
#[test]
fn shared_text_stops_at_the_deadline() {
    const PAST_DEADLINE: Duration = Duration::from_secs(2);
    let mut wrong = Vec::new();
    for query in per_element(10_000) {
        let mut setup = Run::default();
        let deadline = Instant::now() + Duration::from_millis(50);
        setup.cx.deadline = Some(Arc::new(At(deadline)));
        let outcome = run(&query, setup);
        let late = Instant::now().saturating_duration_since(deadline);
        if !matches!(outcome, Err(Error::Limit(LimitExceeded::Deadline))) || late >= PAST_DEADLINE {
            wrong.push(format!(
                "{}: {} {late:?} past the deadline",
                tail(&query),
                brief(&outcome)
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
