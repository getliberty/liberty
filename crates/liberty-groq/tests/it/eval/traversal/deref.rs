//! Batched `->` (audit row `store/deref-roundtrip-per-ref`): a map whose
//! body dereferences paths of its element fetches each chunk's documents
//! with one `get`, and the result is the per-reference one's.

use std::cell::Cell;

use liberty_groq::{DocumentSource, MemorySource, Scan, ScanRequest, SourceError, Value};
use serde_json::json;

use crate::harness::{Run, source};

/// A source that counts its lookups: each `get` is one round trip to a
/// database.
struct Counting {
    inner: MemorySource,
    gets: Cell<usize>,
    fault: Fault,
}

/// How a [`Counting`] source misbehaves.
#[derive(Clone, Copy)]
enum Fault {
    None,
    /// A lookup naming this id fails.
    FailsOn(&'static str),
    /// `get` answers one document fewer than it was asked for.
    Short,
}

impl Counting {
    fn new(inner: MemorySource) -> Self {
        Self::with(inner, Fault::None)
    }

    fn with(inner: MemorySource, fault: Fault) -> Self {
        Self {
            inner,
            gets: Cell::new(0),
            fault,
        }
    }

    /// The lookups since the last call.
    fn take(&self) -> usize {
        self.gets.replace(0)
    }
}

impl DocumentSource for Counting {
    fn scan(&self, request: &ScanRequest) -> Result<Scan<'_>, SourceError> {
        self.inner.scan(request)
    }

    fn get(&self, ids: &[&str]) -> Result<Vec<Option<Value>>, SourceError> {
        self.gets.set(self.gets.get() + 1);
        let mut found = self.inner.get(ids)?;
        match self.fault {
            Fault::FailsOn(id) if ids.contains(&id) => {
                return Err(SourceError::new(format!("lookup of {id} failed")));
            }
            Fault::Short => {
                found.pop();
            }
            Fault::None | Fault::FailsOn(_) => {}
        }
        Ok(found)
    }
}

/// `posts` posts, each with an author and a category (one in three
/// shared, so a chunk names an id more than once), and a dangling and a
/// non-string reference.
fn blog(posts: usize) -> MemorySource {
    blog_by(posts, "a")
}

/// [`blog`] with author ids `{author}{i}`: an id of 32 bytes or more costs
/// its lookup a step (the probe of `->`, SEC-15).
fn blog_by(posts: usize, author: &str) -> MemorySource {
    let mut docs = vec![
        json!({"_id": "c0", "_type": "category", "title": "News"}),
        json!({"_id": "c1", "_type": "category", "title": "Tech"}),
    ];
    for i in 0..posts {
        docs.push(
            json!({"_id": format!("{author}{i}"), "_type": "author", "name": format!("Author {i}")}),
        );
        let author = format!("{author}{}", if i % 3 == 0 { 0 } else { i });
        docs.push(json!({
            "_id": format!("p{i:03}"), "_type": "post", "title": format!("Post {i}"),
            "author": {"_ref": author}, "category": {"_ref": format!("c{}", i % 2)},
            "editor": if i == 1 { json!({"_ref": "gone"}) } else { json!({"_ref": 7}) },
        }));
    }
    source(json!(docs))
}

fn run(query: &str, source: &dyn DocumentSource) -> String {
    Run::default().outcome(query, source)
}

/// Gate: a page of 10 posts with three `->`s each is one lookup, not 30.
#[test]
fn a_page_of_derefs_is_one_lookup() {
    let counting = Counting::new(blog(10));
    let query = r#"*[_type == "post"][0...10]{title, "a": author->name, "c": category->title, "e": editor->_id}"#;
    let batched = run(query, &counting);
    assert_eq!(counting.take(), 1, "{batched}");
    assert_eq!(batched, run(query, &blog(10)));
    assert!(
        batched.contains(r#""a":"Author 0","c":"News","e":null"#),
        "{batched}"
    );
}

/// Without a slice the chunks double, so 40 elements are 6 lookups (1, 2,
/// 4, 8, 16, 9) and `[0]` after the map reads one element ahead of none.
#[test]
fn unsliced_maps_fetch_in_doubling_chunks() {
    let counting = Counting::new(blog(40));
    let all = r#"*[_type == "post"]{"a": author->name}"#;
    assert_eq!(run(all, &counting), run(all, &blog(40)));
    assert_eq!(counting.take(), 6);
    let first = r#"*[_type == "post"]{"a": author->{name}}[0]"#;
    assert_eq!(run(first, &counting), r#"{"a":{"name":"Author 0"}}"#);
    assert_eq!(counting.take(), 1);
}

/// A consumer that reads every element (a pipe, `count`, a filter whose
/// matches are all kept) lets the map under it fetch in chunks; one that
/// may stop (`[0]`, a slice, a sum meeting a non-number) does not.
#[test]
fn a_map_read_to_its_end_by_a_pipe_or_filter_fetches_in_chunks() {
    let map = r#"*[_type == "post"]{"a": author->name}"#;
    for (query, gets) in [
        (format!("{map} | order(a)"), 6),
        (format!("{map} | order(a)[0...3]"), 6),
        (
            format!("{map} | order(a) | score(a match \"Author 1*\")"),
            6,
        ),
        (format!("{map}[a != \"Author 0\"]"), 6),
        (format!("{map}[a != \"Author 0\"] | order(a desc)"), 6),
        (format!("count({map}[a != \"Author 0\"])"), 6),
        (format!("array::compact({map}.a)"), 6),
        (format!("{map}[a != \"Author 0\"][0]"), 2),
        (format!("{map}[0...3]"), 3),
        (format!("math::sum({map})"), 1),
    ] {
        let counting = Counting::new(blog(40));
        let outcome = run(&query, &counting);
        assert!(!outcome.contains("error"), "{query}: {outcome}");
        assert_eq!(outcome, run(&query, &blog(40)));
        assert_eq!(counting.take(), gets, "{query}");
    }
}

/// A map whose `->`s are not plain paths of its element looks each up.
#[test]
fn other_derefs_look_up_one_by_one() {
    let counting = Counting::new(blog(4));
    let query = r#"*[_type == "post"][0...4]{"n": *[_id == ^.author._ref][0]._id, "a": author->{"c": ^.category->title}}"#;
    assert_eq!(run(query, &counting), run(query, &blog(4)));
    assert_eq!(
        counting.take(),
        5,
        "one batch for `author`, four for `^.category`"
    );
}

/// The fewest steps each query needs, as without batching (measured with
/// it off): read-ahead may not charge a step the query would not, and a
/// fetched `->` is charged as the lookup it replaces. Every limit from 0
/// fails below that number and passes from it on.
#[test]
fn batching_costs_the_steps_of_one_lookup_per_reference() {
    let posts = blog_by(20, LONG_ID);
    for (query, fewest) in [
        (
            r#"*[_type == "post"][0...20]{"a": author->name}[0]"#,
            FEWEST[0],
        ),
        (
            r#"*[_type == "post"][0...20]{"a": author->name}[3]"#,
            FEWEST[1],
        ),
        (
            r#"*[_type == "post"][0...20]{"a": author->name}[2...4]"#,
            FEWEST[2],
        ),
        (
            r#"*[_type == "post"][0...20]{"a": author->name, "c": category->title}"#,
            FEWEST[3],
        ),
        (r#"count(*[_type == "post"]{"a": author->name})"#, FEWEST[4]),
    ] {
        for max_steps in fewest.saturating_sub(40)..fewest + 40 {
            let mut run = Run::default();
            run.cx.limits.max_steps = max_steps;
            let outcome = run.outcome(query, &posts);
            assert_eq!(
                outcome.starts_with("error"),
                max_steps < fewest,
                "{query} at {max_steps} steps (fewest {fewest}): {outcome}"
            );
        }
    }
}

/// An author id prefix long enough that each lookup costs a step.
const LONG_ID: &str = "author-with-an-id-long-enough-to-cost-a-step-";

/// Measured with batching off (`deref::batch::map` mapping one by one).
const FEWEST: [u64; 5] = [26, 72, 77, 379, 318];

/// A lookup the query never reaches cannot fail it: `[0]` maps one post,
/// so the failing author of the sixth is never asked for.
#[test]
fn an_unread_element_is_never_looked_up() {
    let failing = Counting::with(blog(10), Fault::FailsOn("a5"));
    let query = r#"*[_type == "post"][0...10]{"a": author->name}[0]"#;
    assert_eq!(run(query, &failing), r#"{"a":"Author 0"}"#);
}

/// A `->` under a condition that does not hold is never looked up.
#[test]
fn a_conditional_deref_is_fetched_only_when_it_runs() {
    let counting = Counting::new(blog(4));
    let query = r#"*[_type == "post"][0...4]{title, defined(missing) => {"a": author->name}}"#;
    assert_eq!(run(query, &counting), run(query, &blog(4)));
    assert_eq!(counting.take(), 0);
}

/// A source answering fewer documents than it was asked for fails the
/// query with a source error, not a null.
#[test]
fn a_short_answer_from_get_is_an_error() {
    let short = Counting::with(blog(4), Fault::Short);
    let query = r#"*[_type == "post"][0...4]{"a": author->name, "c": category->title}"#;
    let outcome = run(query, &short);
    assert!(
        outcome.starts_with("error") && outcome.contains("asked"),
        "{outcome}"
    );
}
