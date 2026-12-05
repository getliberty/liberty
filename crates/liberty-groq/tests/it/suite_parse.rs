//! Parse conformance against the official GROQ test suite.
//!
//! Every in-scope valid query must parse. Every invalid query must be rejected
//! with `Error::Parse`, unless `semantic_invalid.txt` lists it as syntactically
//! fine but invalid by a validation rule that runs after parsing: then it must
//! be rejected with `Error::Validation` by `parse`, or by `evaluate` with the
//! test's parameters (groq-js binds parameters while parsing), with the
//! [`ValidationKind`] its rule names. Only the `unverified:` entries (no
//! known spec or groq-js rule) may still be accepted.

use std::collections::BTreeMap;

use liberty_groq::{
    DateTime, Error, EvalContext, MemorySource, ValidationKind, evaluate, parse_with,
};

use crate::suite_load::{self, SuiteTest};

const SEMANTIC_INVALID: &str = include_str!("semantic_invalid.txt");

/// Reason prefix for invalid tests no known spec or groq-js rule explains.
const UNVERIFIED_PREFIX: &str = "unverified:";

/// Every `unverified:` entry of `semantic_invalid.txt`, listed here so the
/// gaps stay visible and countable. Empty: the last two (`score()` bases)
/// now have a rule.
const UNVERIFIED: [&str; 0] = [];

/// The suite's in-scope tests, or `None` when it is not checked out.
fn load_suite() -> Option<Vec<SuiteTest>> {
    suite_load::load_suite().map(|suite| suite.tests)
}

/// Whether a validation kind is one a rule produces.
type Accepts = fn(&ValidationKind) -> bool;

/// The rules a `semantic_invalid.txt` reason may start with, each with the
/// validation kinds that rule produces.
const RULES: [(&str, Accepts); 12] = [
    ("unknown function", |kind| {
        matches!(
            kind,
            ValidationKind::UnknownFunction | ValidationKind::UnknownNamespace
        )
    }),
    ("arity", |kind| matches!(kind, ValidationKind::Arity { .. })),
    ("score base", |kind| {
        matches!(kind, ValidationKind::ScoreBaseNotCollection)
    }),
    ("boost outside score", |kind| {
        matches!(kind, ValidationKind::BoostOutsideScore)
    }),
    ("select order", |kind| {
        matches!(
            kind,
            ValidationKind::SelectFallbackNotLast | ValidationKind::SelectMultipleFallbacks
        )
    }),
    ("non-constant slice bound", |kind| {
        matches!(kind, ValidationKind::NonConstantSlice)
    }),
    ("non-integer slice bound", |kind| {
        matches!(kind, ValidationKind::NonIntegerSlice)
    }),
    ("non-integer index", |kind| {
        matches!(kind, ValidationKind::NonIntegerIndex)
    }),
    ("undefined parameter", |kind| {
        matches!(kind, ValidationKind::UndefinedParameter)
    }),
    ("custom function", |kind| {
        matches!(
            kind,
            ValidationKind::CustomParamUsedTwice
                | ValidationKind::CustomParentEscapes
                | ValidationKind::CustomRecursion
                | ValidationKind::CustomBodyShape
                | ValidationKind::Arity { .. }
        )
    }),
    ("diff selector", |kind| {
        matches!(kind, ValidationKind::InvalidDiffSelector)
    }),
    ("unnamed attribute", |kind| {
        matches!(kind, ValidationKind::UnnamedObjectAttribute)
    }),
];

/// The rule a listed reason names; `None` for `unverified:` reasons.
type Rule = Option<Accepts>;

/// `semantic_invalid.txt`: `<_id> <reason>` per line; `#` starts a comment.
fn semantic_invalid() -> BTreeMap<&'static str, (&'static str, Rule)> {
    let mut entries = BTreeMap::new();
    for line in SEMANTIC_INVALID.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (id, reason) = line.split_once(' ').expect("line is `<_id> <reason>`");
        let rule = if reason.starts_with(UNVERIFIED_PREFIX) {
            assert!(
                UNVERIFIED.contains(&id),
                "{id}: `{UNVERIFIED_PREFIX}` entries must also be listed in UNVERIFIED"
            );
            None
        } else {
            let (_, accepts) = RULES
                .iter()
                .find(|(rule, _)| reason.starts_with(rule))
                .unwrap_or_else(|| panic!("{id}: reason {reason:?} must start with a rule"));
            Some(*accepts)
        };
        assert!(
            entries.insert(id, (reason, rule)).is_none(),
            "{id} listed twice"
        );
    }
    for id in UNVERIFIED {
        let reason = entries.get(id).map_or("", |(reason, _)| reason);
        assert!(
            reason.starts_with(UNVERIFIED_PREFIX),
            "UNVERIFIED lists {id}, which needs an `{UNVERIFIED_PREFIX}` entry in semantic_invalid.txt"
        );
    }
    entries
}

/// `parse`, then (for listed semantic cases) parameter binding through
/// `evaluate` with the test's parameters over no documents.
fn validate(test: &SuiteTest) -> Result<(), Error> {
    let query = parse_with(&test.query, &test.options())?;
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.params.clone_from(&test.params);
    evaluate(&query, &MemorySource::default(), &cx).map(|_| ())
}

#[test]
fn suite_valid_queries_parse() {
    let Some(tests) = load_suite() else { return };
    let valid: Vec<_> = tests.iter().filter(|t| t.valid).collect();
    let mut failures = Vec::new();
    for test in &valid {
        if let Err(err) = parse_with(&test.query, &test.options()) {
            failures.push(format!("{}: {:?}: {err:?}", test.id, test.query));
        }
    }
    assert!(
        failures.is_empty(),
        "{} valid queries failed to parse:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn suite_invalid_queries_are_rejected() {
    let Some(tests) = load_suite() else { return };
    let listed = semantic_invalid();
    let invalid: Vec<_> = tests.iter().filter(|t| !t.valid).collect();
    let (mut rejected, mut validated, mut accepted) = (0, 0, 0);
    let mut problems = Vec::new();
    for test in &invalid {
        let Some(&(reason, rule)) = listed.get(test.id.as_str()) else {
            match parse_with(&test.query, &test.options()) {
                Err(Error::Parse { .. }) => rejected += 1,
                Ok(_) => problems.push(format!(
                    "{}: {:?} parsed but the suite says it is invalid",
                    test.id, test.query
                )),
                Err(other) => problems.push(format!(
                    "{}: expected a parse error, got {other:?}; list it in semantic_invalid.txt",
                    test.id
                )),
            }
            continue;
        };
        match (validate(test), rule) {
            (Err(Error::Parse { message, .. }), _) => problems.push(format!(
                "{}: listed as semantic but is a parse error ({message}); unlist it",
                test.id
            )),
            (Err(Error::Validation { kind, .. }), Some(accepts)) if accepts(&kind) => {
                validated += 1;
            }
            (Err(Error::Validation { kind, .. }), Some(_)) => problems.push(format!(
                "{}: rejected with {kind:?}, but the listed rule is {reason:?}",
                test.id
            )),
            // `unverified:` entries: no known rule rejects them.
            (Ok(()), None) => accepted += 1,
            (other, _) => problems.push(format!(
                "{}: expected a validation error, got {other:?}",
                test.id
            )),
        }
    }
    for id in listed.keys() {
        if !invalid.iter().any(|t| t.id == *id) {
            problems.push(format!("{id}: listed but not an in-scope invalid test"));
        }
    }
    eprintln!(
        "invalid queries rejected by the parser: {rejected} / {}; semantic: {} \
         (validated {validated}, accepted {accepted} of {} unverified)",
        invalid.len(),
        listed.len(),
        UNVERIFIED.len()
    );
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
