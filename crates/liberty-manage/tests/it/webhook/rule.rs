//! The rule: operations, filter and projection compiled once, drafts and
//! versions.

use liberty_core::{DocumentId, Limits};
use liberty_groq::{DateTime, DeltaContext, MemorySource, QueryCache};
use liberty_manage::webhook::{Change, Rule, RuleError, Skip, Verdict};
use serde_json::{Value as Json, json};

use super::{base, compiled, config, doc, id, project, rule};

fn verdict(rule: &Rule, id: &DocumentId, change: &Change) -> Verdict {
    let cx = DeltaContext::new(Limits::DEFAULT.query);
    rule.evaluate(id, change, &MemorySource::default(), (&cx, DateTime::EPOCH))
        .unwrap_or_else(|e| panic!("{e}"))
}

fn body(verdict: Verdict) -> Json {
    match verdict {
        Verdict::Deliver { body, .. } => body.to_json(),
        Verdict::Skip(skip) => panic!("skipped: {skip:?}"),
    }
}

#[test]
fn rule_on_create_update_delete() {
    let only_delete = rule(json!({"on": ["delete"]}));
    let post = id("post-1");
    let (old, new) = (
        doc(json!({"_id": "post-1", "v": 1})),
        doc(json!({"_id": "post-1", "v": 2})),
    );
    let created = verdict(&only_delete, &post, &Change::Created { after: new.clone() });
    assert_eq!(created, Verdict::Skip(Skip::Operation));
    let updated = Change::Updated {
        before: old.clone(),
        after: new.clone(),
    };
    assert_eq!(
        verdict(&only_delete, &post, &updated),
        Verdict::Skip(Skip::Operation)
    );
    // Without a projection the body is the document the rule saw: after
    // the change, or before a delete (unverified: settle with fixture
    // `mgmt-hook-delete-scope`).
    let deleted = verdict(
        &only_delete,
        &post,
        &Change::Deleted {
            before: old.clone(),
        },
    );
    assert_eq!(body(deleted), json!({"_id": "post-1", "v": 1}));
    let all = rule(json!({"on": ["create", "update", "delete"],
        "projection": "{'op': delta::operation(), 'was': before().v, v}"}));
    let updated = Change::Updated {
        before: old.clone(),
        after: new.clone(),
    };
    assert_eq!(
        body(verdict(&all, &post, &updated)),
        json!({"op": "update", "was": 1, "v": 2})
    );
    let created = verdict(&all, &post, &Change::Created { after: new });
    assert_eq!(body(created), json!({"op": "create", "was": null, "v": 2}));
    let deleted = verdict(&all, &post, &Change::Deleted { before: old });
    assert_eq!(body(deleted), json!({"op": "delete", "was": 1, "v": 1}));
}

#[test]
fn filter_and_projection_compile_once() {
    let bad_filter = config(base(json!({"on": ["create"], "filter": "_type == "})));
    assert!(
        matches!(compiled(&bad_filter), Err(RuleError::Filter(_))),
        "{bad_filter:?}"
    );
    // A write's check refuses what delivery would.
    assert!(matches!(bad_filter.check_rule(), Err(RuleError::Filter(_))));
    let bad_projection = config(base(json!({"on": ["create"], "projection": "{"})));
    assert!(
        matches!(compiled(&bad_projection), Err(RuleError::Projection(_))),
        "{bad_projection:?}"
    );
    assert!(matches!(
        bad_projection.check_rule(),
        Err(RuleError::Projection(_))
    ));
    let unknown_function = config(base(json!({"on": ["create"], "filter": "nope()"})));
    assert!(matches!(
        compiled(&unknown_function),
        Err(RuleError::Filter(_))
    ));
    // One compiled rule decides every change; `before()` and `delta::`
    // are available to the filter.
    let rule = rule(json!({"on": ["create", "update"],
        "filter": "_type == 'product' && before().price > after().price", "projection": "{price}"}));
    let product = |price: i64| doc(json!({"_id": "p", "_type": "product", "price": price}));
    let cheaper = Change::Updated {
        before: product(10),
        after: product(8),
    };
    assert_eq!(
        body(verdict(&rule, &id("p"), &cheaper)),
        json!({"price": 8})
    );
    let dearer = Change::Updated {
        before: product(8),
        after: product(10),
    };
    assert_eq!(
        verdict(&rule, &id("p"), &dearer),
        Verdict::Skip(Skip::Filter)
    );
    assert_eq!(
        verdict(&rule, &id("p"), &Change::Created { after: product(1) }),
        Verdict::Skip(Skip::Filter)
    );
    // A blank filter is no filter.
    let blank = config(base(json!({"on": ["create"], "filter": "  "})));
    assert!(compiled(&blank).is_ok() && blank.check_rule().is_ok());
}

#[test]
fn hooks_with_one_rule_compile_it_once_per_project() {
    let queries = QueryCache::new(Limits::DEFAULT.query_cache);
    let hook = config(base(json!({"on": ["create"],
        "filter": "_type == 'post'", "projection": "{_id, title}"})));
    let (p1, p2) = (project("p1"), project("p2"));
    for _ in 0..3 {
        hook.rule(&queries, &p1, Limits::DEFAULT.query)
            .unwrap_or_else(|e| panic!("{e}"));
    }
    // The filter and the projection compiled once, then kept.
    let tally = queries.stats();
    assert_eq!((tally.misses, tally.hits), (2, 4));
    // Another project's hook with the same texts never shares p1's entries.
    hook.rule(&queries, &p2, Limits::DEFAULT.query)
        .unwrap_or_else(|e| panic!("{e}"));
    let tally = queries.stats();
    assert_eq!((tally.misses, tally.hits, queries.len()), (4, 4, 4));
    // A write's check compiles the same texts and keeps nothing.
    hook.check_rule().unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(queries.stats(), tally);
}

#[test]
fn drafts_excluded_unless_include_drafts() {
    let change = || Change::Created {
        after: doc(json!({"_id": "drafts.post-1"})),
    };
    let (draft, version) = (id("drafts.post-1"), id("versions.r1.post-1"));
    let default = rule(json!({"on": ["create"]}));
    assert_eq!(
        verdict(&default, &draft, &change()),
        Verdict::Skip(Skip::Draft)
    );
    assert_eq!(
        verdict(&default, &version, &change()),
        Verdict::Skip(Skip::Version)
    );
    let mut drafts = base(json!({"on": ["create"]}));
    drafts["includeDrafts"] = json!(true);
    let drafts = compiled(&config(drafts)).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        verdict(&drafts, &draft, &change()),
        Verdict::Deliver { .. }
    ));
    assert_eq!(
        verdict(&drafts, &version, &change()),
        Verdict::Skip(Skip::Version)
    );
    let mut versions = base(json!({"on": ["create"]}));
    versions["includeAllVersions"] = json!(true);
    let versions = compiled(&config(versions)).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        verdict(&versions, &version, &change()),
        Verdict::Deliver { .. }
    ));
    assert_eq!(
        verdict(&versions, &draft, &change()),
        Verdict::Skip(Skip::Draft)
    );
}
