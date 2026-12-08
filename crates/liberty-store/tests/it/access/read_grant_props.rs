//! Property test: `ReadGrant` conservative pushdown constraint and compiled
//! GROQ evaluator oracle always agree across generated documents, identities,
//! and grant filters.

use std::cell::RefCell;
use std::sync::Arc;

use liberty_groq::{
    Constraint, DocumentSource, Guarantee, MemorySource, Residual, Scan, ScanRequest, SourceError,
    Value, evaluate, evaluate_at, parse,
};
use liberty_store::ReadGrant;
use proptest::prelude::*;
use serde_json::json;

#[derive(Default)]
struct Probe {
    scans: RefCell<Vec<ScanRequest>>,
}

impl DocumentSource for Probe {
    fn scan(&self, request: &ScanRequest) -> Result<Scan<'_>, SourceError> {
        self.scans.borrow_mut().push(request.clone());
        Ok(Scan {
            docs: Box::new(std::iter::empty()),
            guarantee: Guarantee::default(),
        })
    }

    fn get(&self, _ids: &[&str]) -> Result<Vec<Option<Value>>, SourceError> {
        Ok(Vec::new())
    }
}

fn build_read_grant(filters: &[&str], identity: Option<&str>) -> ReadGrant {
    let caller = liberty_groq::Caller {
        identity: identity.map(Arc::from),
        sanity: None,
    };
    let cx = ReadGrant::eval_context(&caller);

    let mut disjuncts = Vec::new();
    let mut all_have_pushdown = true;
    let mut all_exact = true;
    let mut compiled = Vec::new();

    for &filter in filters {
        let expr = Arc::new(parse(filter).unwrap());
        let scan = parse(&format!("*[true && (\n{filter}\n)]")).unwrap();
        let probe = Probe::default();
        evaluate(&scan, &probe, &cx).unwrap();
        let mut scans = probe.scans.into_inner();
        let req = scans.pop().unwrap();
        assert_eq!(scans.len(), 0);
        assert!(req.slice.is_none());
        assert_eq!(req.order, Vec::new());
        if req.constraints.is_empty() && req.residual == Residual::None {
            return ReadGrant::allow_all();
        }
        if req.constraints.is_empty() {
            all_have_pushdown = false;
            all_exact = false;
        } else {
            let c = if req.constraints.len() == 1 {
                req.constraints.into_iter().next().unwrap()
            } else {
                Constraint::And(req.constraints)
            };
            disjuncts.push(c);
            all_exact &= req.residual == Residual::None;
        }
        compiled.push((filter.to_owned(), expr));
    }
    let pushdown = if all_have_pushdown {
        if disjuncts.len() == 1 {
            disjuncts.pop()
        } else {
            Some(Constraint::Or(disjuncts))
        }
    } else {
        None
    };
    ReadGrant::from_compiled(pushdown, all_exact, compiled, caller)
}

fn direct_eval(filters: &[&str], identity: Option<&str>, doc: &Value) -> bool {
    let caller = liberty_groq::Caller {
        identity: identity.map(Arc::from),
        sanity: None,
    };
    let cx = ReadGrant::eval_context(&caller);
    let source = MemorySource::default();
    filters.iter().any(|filter| {
        let query = parse(filter).unwrap();
        evaluate_at(&query, &source, &cx, doc).unwrap() == Value::Bool(true)
    })
}

#[derive(Clone, Debug)]
enum AuthorField {
    Missing,
    Null,
    NullRef,
    Ref(&'static str),
}

fn doc_strategy() -> impl Strategy<Value = Value> {
    let id = prop_oneof![
        Just("p1"),
        Just("drafts.p1"),
        Just("versions.r1.p1"),
        Just("c1"),
        Just("bad..id"),
    ];
    let ty = prop_oneof![Just("post"), Just("comment"), Just("page"), Just("secret")];
    let author = prop_oneof![
        Just(AuthorField::Missing),
        Just(AuthorField::Null),
        Just(AuthorField::NullRef),
        Just(AuthorField::Ref("u1")),
        Just(AuthorField::Ref("u2")),
    ];
    let tags = proptest::collection::vec(prop_oneof![Just("a"), Just("b")], 0..3);
    let published = any::<bool>();
    (id, ty, author, tags, published).prop_map(|(id, ty, author, tags, published)| {
        let mut map = serde_json::Map::new();
        map.insert("_id".to_owned(), json!(id));
        map.insert("_type".to_owned(), json!(ty));
        match author {
            AuthorField::Missing => {}
            AuthorField::Null => {
                map.insert("author".to_owned(), json!(null));
            }
            AuthorField::NullRef => {
                map.insert("author".to_owned(), json!({ "_ref": null }));
            }
            AuthorField::Ref(a) => {
                map.insert("author".to_owned(), json!({ "_ref": a }));
            }
        }
        map.insert("tags".to_owned(), json!(tags));
        map.insert("published".to_owned(), json!(published));
        Value::from(serde_json::Value::Object(map))
    })
}

const FILTER_SETS: &[&[&str]] = &[
    &[r#"_id in path("**")"#],
    &[r#"_id in path("drafts.**") || _id in path("versions.**")"#],
    &[r#"_type == "post" && author._ref == $identity"#],
    &[r#"_type == "post" && !(_id in path("drafts.**"))"#],
    &[r#"_type == "post" && count(tags) > 0"#],
    &[r#"_type == "comment""#, "author._ref == $identity"],
    &["published == true", "count(tags) > 1"],
    &["author._ref == identity()"],
    &[r#""post""#],
    &["0"],
    &["1 + 2"],
    &["$identity"],
    &[r#"_type == "post" // trailing comment"#],
    &["false"],
    &["true"],
];

proptest! {
    #[test]
    fn read_grant_pushdown_and_evaluator_agree(
        filter_idx in 0..FILTER_SETS.len(),
        identity_idx in 0..3usize,
        doc in doc_strategy(),
    ) {
        let filters = FILTER_SETS[filter_idx];
        let identity = match identity_idx {
            0 => Some("u1"),
            1 => Some("u2"),
            _ => None,
        };
        let grant = build_read_grant(filters, identity);
        if matches!(filters, [r#""post""# | "0" | "1 + 2" | "$identity"]) {
            prop_assert!(!grant.is_allow_all());
        }
        let direct = direct_eval(filters, identity, &doc);
        let pushdown = grant.matches_pushdown(&doc);
        let oracle = grant.allows_doc(&doc).unwrap();
        if direct {
            prop_assert!(pushdown, "pushdown dropped allowed doc");
        }
        prop_assert_eq!(pushdown && oracle, direct);
        prop_assert_eq!(oracle, direct);
    }
}
