//! `Query::reads_documents` is sound: every suite query that parses and is
//! classified as not reading documents is evaluated over a source that
//! fails every read, and no evaluation may reach it. A server skips opening
//! a source (a pooled connection) for such a query, so a wrong `false`
//! would answer from no documents; this is the general proof behind
//! `ir::reads`, whose unit tests only pin known shapes.

use liberty_groq::{
    DateTime, DocumentSource, Error, EvalContext, Scan, ScanRequest, SourceError, Value, evaluate,
    parse_with,
};

use crate::suite_load::load_suite;

/// A source that fails every read: reaching it is the finding.
struct Unreadable;

impl DocumentSource for Unreadable {
    fn scan(&self, _request: &ScanRequest) -> Result<Scan<'_>, SourceError> {
        Err(SourceError::new(
            "read by a query classified as reading nothing",
        ))
    }

    fn get(&self, _ids: &[&str]) -> Result<Vec<Option<Value>>, SourceError> {
        Err(SourceError::new(
            "read by a query classified as reading nothing",
        ))
    }
}

#[test]
fn queries_that_read_nothing_never_reach_the_source() {
    let Some(suite) = load_suite() else { return };
    let (mut reading, mut not_reading, mut misclassified) = (0, 0, Vec::new());
    for test in &suite.tests {
        let Ok(query) = parse_with(&test.query, &test.options()) else {
            continue;
        };
        if query.reads_documents() {
            reading += 1;
            continue;
        }
        not_reading += 1;
        let mut cx = EvalContext::new(DateTime::EPOCH);
        cx.params.clone_from(&test.params);
        if let Err(Error::Source(error)) = evaluate(&query, &Unreadable, &cx) {
            misclassified.push(format!("{}: {:?}: {error}", test.id, test.query));
        }
    }
    eprintln!("{not_reading} suite queries read no documents, {reading} do");
    assert!(
        reading > 0 && not_reading > 0,
        "both kinds must occur: {reading} reading, {not_reading} not"
    );
    assert!(
        misclassified.is_empty(),
        "{} queries classified as reading nothing read documents:\n{}",
        misclassified.len(),
        misclassified.join("\n")
    );
}
