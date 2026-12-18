//! Evidence that a canned error is made up: the same recording answers the
//! identical request (method, path, raw query and body) with a 2xx in
//! another test that reached the same server state. A server answers one
//! request in one state one way, so the 4xx was chosen by the test to drive
//! the client's error handling, whatever its body. Decided from the
//! recorded answers alone, never from a list of tests.
//!
//! Only statuses that cannot depend on state are ruled this way
//! ([`STATELESS_ERRORS`]); a 404, 409, 410 or 412 can be right in one
//! test and wrong in its twin (a document deleted first), so the body rules
//! of `replay/verdict.rs` judge those. The state is the same when both
//! tests made the same successful writes, in order, before the request.
//!
//! O(e · n) for e canned 4xx among n requests (e is a few dozen).

use super::canned::Canned;
use super::fixture::Fixture;

/// The 4xx statuses that depend on the request alone: malformed, too
/// large, of the wrong media type, or unprocessable.
const STATELESS_ERRORS: &[u16] = &[400, 413, 415, 422];

/// Marks every stateless canned 4xx with a 2xx twin as
/// [`Canned::Contradicted`].
pub(in crate::suites::client_unit) fn mark_contradicted(fixtures: &mut [Fixture]) {
    let contradicted: Vec<usize> = fixtures
        .iter()
        .enumerate()
        .filter(|(_, fixture)| stateless_error(&fixture.canned).is_some())
        .filter(|(_, fixture)| {
            let state = writes_before(fixtures, fixture);
            fixtures.iter().any(|other| {
                succeeded(&other.canned)
                    && !same_test(fixture, other)
                    && identical(fixture, other)
                    && writes_before(fixtures, other) == state
            })
        })
        .map(|(index, _)| index)
        .collect();
    for index in contradicted {
        if let Some(status) = stateless_error(&fixtures[index].canned) {
            fixtures[index].canned = Canned::Contradicted { status };
        }
    }
}

fn stateless_error(canned: &Canned) -> Option<u16> {
    match canned {
        Canned::Status { status, .. } if STATELESS_ERRORS.contains(status) => Some(*status),
        _ => None,
    }
}

fn succeeded(canned: &Canned) -> bool {
    matches!(canned, Canned::Status { status, .. } if (200..300).contains(status))
}

fn same_test(a: &Fixture, b: &Fixture) -> bool {
    a.file == b.file && a.test == b.test
}

fn identical(a: &Fixture, b: &Fixture) -> bool {
    a.method == b.method && a.path == b.path && a.raw_query == b.raw_query && a.body == b.body
}

/// The successful writes `fixture`'s test made before it, in order, as
/// their request shapes: the server state the request met.
fn writes_before<'a>(
    fixtures: &'a [Fixture],
    fixture: &Fixture,
) -> Vec<(
    &'a str,
    &'a str,
    Option<&'a str>,
    Option<&'a super::fixture::Body>,
)> {
    let mut writes: Vec<&Fixture> = fixtures
        .iter()
        .filter(|other| {
            same_test(fixture, other)
                && other.ordinal < fixture.ordinal
                && other.writes()
                && succeeded(&other.canned)
        })
        .collect();
    writes.sort_by_key(|write| write.ordinal);
    writes
        .into_iter()
        .map(|w| {
            (
                w.method.as_str(),
                w.path.as_str(),
                w.raw_query.as_deref(),
                w.body.as_ref(),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::{CaseId, SuiteId};
    use crate::suites::client_unit::record::canned::CannedBody;
    use crate::suites::client_unit::record::fixture::Target;

    fn request(
        test: &str,
        n: u32,
        method: &str,
        path: &str,
        status: u16,
        body: CannedBody,
    ) -> Fixture {
        Fixture {
            id: CaseId::new(SuiteId::new("client-unit"), format!("t.ts::{test}#{n}")),
            file: "t.ts".into(),
            test: test.into(),
            ordinal: n,
            method: method.into(),
            target: Target::Global,
            path: path.into(),
            raw_query: None,
            query: Vec::new(),
            headers: Vec::new(),
            body: None,
            canned: Canned::Status { status, body },
        }
    }

    fn get(test: &str, n: u32, path: &str, status: u16, body: CannedBody) -> Fixture {
        request(test, n, "GET", path, status, body)
    }

    fn marked(mut fixtures: Vec<Fixture>) -> Vec<Canned> {
        mark_contradicted(&mut fixtures);
        fixtures.into_iter().map(|f| f.canned).collect()
    }

    #[test]
    fn a_stateless_4xx_with_a_2xx_twin_in_another_test_is_contradicted_whatever_its_body() {
        let canned = marked(vec![
            get("ok", 0, "/v1/projects/p", 200, CannedBody::Empty),
            get("bad", 0, "/v1/projects/p", 400, CannedBody::Boom),
            get("other", 0, "/v1/projects/q", 400, CannedBody::Boom),
            get("auth", 0, "/v1/projects/p", 401, CannedBody::Boom),
        ]);
        assert_eq!(canned[1], Canned::Contradicted { status: 400 });
        // No twin: the body decides.
        assert!(matches!(canned[2], Canned::Status { status: 400, .. }));
        // Credentials stay credentials.
        assert!(matches!(canned[3], Canned::Status { status: 401, .. }));
    }

    #[test]
    fn a_twin_must_match_query_and_body_and_come_from_another_test() {
        let mut other_query = get("a", 0, "/v1/data/query/d", 200, CannedBody::Empty);
        other_query.raw_query = Some("query=*".into());
        let canned = marked(vec![
            other_query,
            get("b", 0, "/v1/data/query/d", 400, CannedBody::Boom),
            // The same test answering both ways is no evidence.
            get("c", 0, "/v1/projects/p", 200, CannedBody::Empty),
            get("c", 1, "/v1/projects/p", 400, CannedBody::Boom),
        ]);
        assert!(matches!(canned[1], Canned::Status { status: 400, .. }));
        assert!(matches!(canned[3], Canned::Status { status: 400, .. }));
    }

    #[test]
    fn a_twin_must_have_made_the_same_writes_first() {
        let write =
            |test: &str| request(test, 0, "POST", "/v1/data/mutate/d", 200, CannedBody::Empty);
        let canned = marked(vec![
            write("after-write"),
            get("after-write", 1, "/v1/data/doc/d/x", 400, CannedBody::Boom),
            // Another state: no write first.
            get("fresh", 0, "/v1/data/doc/d/x", 200, CannedBody::Empty),
        ]);
        assert!(matches!(canned[1], Canned::Status { status: 400, .. }));
        let canned = marked(vec![
            write("after-write"),
            get("after-write", 1, "/v1/data/doc/d/x", 400, CannedBody::Boom),
            write("same-state"),
            get("same-state", 1, "/v1/data/doc/d/x", 200, CannedBody::Empty),
        ]);
        assert_eq!(canned[1], Canned::Contradicted { status: 400 });
    }

    #[test]
    fn a_delete_then_404_is_never_synthetic() {
        let canned = marked(vec![
            request(
                "delete",
                0,
                "DELETE",
                "/v1/comments/c",
                200,
                CannedBody::Empty,
            ),
            get("delete", 1, "/v1/comments/c", 404, CannedBody::Boom),
            get("read", 0, "/v1/comments/c", 200, CannedBody::Empty),
            // Even in the same state, a 404 depends on state.
            get("missing", 0, "/v1/comments/c", 404, CannedBody::Boom),
        ]);
        assert!(matches!(canned[1], Canned::Status { status: 404, .. }));
        assert!(matches!(canned[3], Canned::Status { status: 404, .. }));
    }
}
