//! No accidental quadratics: work at 4n is at most 4× the work at n plus a
//! constant, counted by the operations themselves (`Report`), never timed.

use liberty_value::{Array, Report, Str, UniqueEntries, Value};

/// Slack for fixed per-call costs.
const C: usize = 64;

fn assert_linear(name: &str, work: impl Fn(usize) -> Report) {
    for n in [256, 1_024, 4_096] {
        let (small, large) = (work(n).work, work(4 * n).work);
        assert!(
            large <= 4 * small + C,
            "{name}: work({}) = {large} > 4 × work({n}) = 4 × {small} + {C}",
            4 * n
        );
    }
}

fn parse_report(text: &str) -> Report {
    Value::parse_with_report(text.as_bytes()).unwrap().1
}

#[test]
fn parses_objects_with_many_keys_in_linear_work() {
    assert_linear("distinct keys", |n| {
        let fields: Vec<String> = (0..n).map(|i| format!(r#""field{i}":{i}"#)).collect();
        parse_report(&format!("{{{}}}", fields.join(",")))
    });
    assert_linear("every key twice", |n| {
        let fields: Vec<String> = (0..2 * n).map(|i| format!(r#""k{}":{i}"#, i % n)).collect();
        parse_report(&format!("{{{}}}", fields.join(",")))
    });
}

#[test]
fn parses_long_arrays_of_documents_in_linear_work() {
    assert_linear("array of objects", |n| {
        let items: Vec<String> = (0..n)
            .map(|i| format!(r#"{{"_key":"k{i}","_type":"span","text":"t{i}"}}"#))
            .collect();
        parse_report(&format!("[{}]", items.join(",")))
    });
}

#[test]
fn builds_objects_in_linear_work() {
    assert_linear("object builder", |n| {
        let mut builder = liberty_value::Object::builder();
        for i in 0..n {
            builder.insert(Str::from(format!("k{i}")), Value::Null);
        }
        builder.build_with_report().1
    });
}

/// Mutate's patch path maps (`set`, `inc`, ...) read their paths through
/// `UniqueEntries`; a `/mutate` body may hold a million of them.
#[test]
fn unique_entries_scale_linearly() {
    let collect = |n: usize, keys: usize| {
        let mut entries = UniqueEntries::default();
        for i in 0..n {
            entries.insert(Str::from(format!("p{}", i % keys)), i);
        }
        entries.into_vec_with_report().1
    };
    assert_linear("distinct keys", |n| collect(n, n));
    assert_linear("every key twice", |n| collect(2 * n, n));
}

#[test]
fn appends_slices_in_work_independent_of_their_length() {
    // Mendoza `ArrayAppendSlice`: 8 slices of a shared array of n elements.
    assert_linear("append slices", |n| {
        let source: Array = (0..n).map(|i| Value::from(i.to_string())).collect();
        let mut builder = Array::builder();
        for part in 0..8 {
            builder
                .append_slice(&source, part * n / 8..(part + 1) * n / 8)
                .unwrap();
        }
        builder.build_with_report().1
    });
    let report = |n: usize| {
        let source: Array = (0..n).map(|i| Value::from(i.to_string())).collect();
        let mut builder = Array::builder();
        builder.append_slice(&source, 0..n / 2).unwrap();
        builder.push(Value::Null);
        builder.append_slice(&source, n / 2..n).unwrap();
        builder.build_with_report().1.work
    };
    assert_eq!(report(1_000), report(100_000), "views, not element clones");
}

/// `work(4n) ≤ 4 · work(n) · log₂(4n) / log₂(n) + C`: the bound for work
/// that is O(n log n) in total (amortised O(log n) per call).
fn assert_n_log_n(name: &str, work: impl Fn(usize) -> usize) {
    for n in [1_024_usize, 4_096, 16_384] {
        let (small, large) = (work(n), work(4 * n));
        let log = |x: usize| x.ilog2() as usize;
        let bound = 4 * small * log(4 * n) / log(n) + C;
        assert!(
            large <= bound,
            "{name}: work({}) = {large} > 4 × work({n}) × log factor = {bound}",
            4 * n
        );
    }
}

/// `push` and `insert(len, _)` are `splice(len..len, [v])`.
fn push(array: &mut Array, i: usize) -> Report {
    let len = array.len();
    array
        .splice(len..len, [Value::from(i.to_string())])
        .unwrap()
}

#[test]
fn grows_and_shrinks_at_the_end_in_amortised_log_work() {
    assert_n_log_n("push loop", |n| {
        let mut array = Array::new();
        (0..n).map(|i| push(&mut array, i).work).sum()
    });
    // `remove` at the end is `splice(len - 1..len, [])`.
    assert_n_log_n("pop loop", |n| {
        let mut array = Array::new();
        for i in 0..n {
            push(&mut array, i);
        }
        (0..n)
            .map(|_| {
                let len = array.len();
                array.splice(len - 1..len, []).unwrap().work
            })
            .sum()
    });
}

#[test]
fn push_insert_and_remove_share_the_measured_path() {
    let mut array = Array::new();
    for i in 0..10_000 {
        array.push(Value::from(i.to_string()));
    }
    let len = array.len();
    array.insert(len, Value::Null).unwrap();
    assert!(array.remove(len).is_some_and(|v| v.is_null()));
    assert_eq!(array.len(), 10_000);
    assert_eq!(array.get(9_999).and_then(Value::as_str), Some("9999"));
}
