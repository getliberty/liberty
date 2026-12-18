//! When a replayed request passes: the
//! server serves the route and accepts the request's shape, and where the
//! canned answer is one a server would send, answers in its class. What is
//! compared is decided from the canned answer alone ([`comparable`]), never
//! from a list of endpoints. Canned bodies are never compared, only the
//! `{"error": {"type"}}` shape of a typed canned error.
//!
//! 1. No answer, or the route not served (405, 501, or a 404 that names no
//!    resource), or a 5xx: rejected.
//! 2. A comparable canned answer: the same status class; a typed canned
//!    error also needs a typed error body back.
//! 3. Otherwise (or when the class differs) a 4xx is rejected unless it is
//!    a precondition failure of a stateful request ([`is_precondition`]):
//!    a typed error of [`PRECONDITIONS`], or a `mutationError` whose every
//!    item is one (the hosted mutate envelope).

use liberty_wire::error::codes::ErrorCode;

use crate::suites::client_unit::record::canned::{Canned, CannedBody, TypedError};
use crate::suites::client_unit::route::Kind;

/// The error types of a precondition failure: the request was well formed
/// and understood, and failed only on the state it met (a document that
/// exists or not, a revision, a transaction id). The one list of them.
pub(in crate::suites::client_unit) const PRECONDITIONS: &[ErrorCode] = &[
    ErrorCode::DocumentAlreadyExists,
    ErrorCode::RevisionMismatch,
    ErrorCode::TransactionAlreadyExists,
    ErrorCode::TransactionConflict,
];

/// What the body of the server's answer says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::suites::client_unit) enum AnswerBody {
    /// A content-lake error.
    Typed(TypedError),
    /// An error that names what is missing or wrong (a Boom body with an
    /// `errorCode`, or a message other than the bare reason phrase).
    Named,
    /// Nothing specific: no error, an empty or unreadable body, or a Boom
    /// body whose message is only the status's reason phrase.
    Generic,
}

/// What the server answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::suites::client_unit) enum Answer {
    Status {
        status: u16,
        body: AnswerBody,
    },
    /// No answer: the connection failed or the time ran out.
    None(String),
}

/// A status class: `2` for 2xx, …
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::suites::client_unit) struct Class(u16);

impl Class {
    fn of(status: u16) -> Self {
        Self(status / 100)
    }
}

/// The answer a comparable canned answer asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::suites::client_unit) struct Wanted {
    class: Class,
    /// The canned error was typed (`{"error": {"type"}}`).
    typed: bool,
}

/// Why a canned answer is not compared with the server's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::suites::client_unit) enum NotComparable {
    /// 401/403: every replayed request carries the dev token instead of the
    /// test's credentials.
    Credentials,
    /// 429 or 5xx: a simulated overload or fault (retry tests), which no
    /// request can make a healthy server answer.
    SimulatedFault,
    /// A 4xx made up to drive the client's error handling, and the evidence.
    Synthetic(Evidence),
    /// The test made the transport fail, or no answer was noted.
    NoStatus,
}

/// Why a canned 4xx counts as made up, strongest evidence first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::suites::client_unit) enum Evidence {
    /// The recording answers the identical request with a 2xx elsewhere.
    SuccessTwin,
    /// It has no body.
    NoBody,
    /// Its body has no shape the API sends (plain text, unknown JSON, or a
    /// message on a status other than 404).
    NoShape,
}

/// What the canned answer asks of the server's, or why it cannot.
pub(in crate::suites::client_unit) fn comparable(canned: &Canned) -> Result<Wanted, NotComparable> {
    match canned {
        Canned::Status {
            status: 401 | 403, ..
        } => Err(NotComparable::Credentials),
        Canned::Status { status, .. } if *status == 429 || *status >= 500 => {
            Err(NotComparable::SimulatedFault)
        }
        Canned::Contradicted { .. } => Err(NotComparable::Synthetic(Evidence::SuccessTwin)),
        Canned::Status { status, body } if (400..500).contains(status) => match body {
            CannedBody::Empty => Err(NotComparable::Synthetic(Evidence::NoBody)),
            CannedBody::Message if *status == 404 => Ok(Wanted {
                class: Class::of(*status),
                typed: false,
            }),
            CannedBody::Message | CannedBody::Unshaped => {
                Err(NotComparable::Synthetic(Evidence::NoShape))
            }
            CannedBody::Typed(_) => Ok(Wanted {
                class: Class::of(*status),
                typed: true,
            }),
            CannedBody::Boom => Ok(Wanted {
                class: Class::of(*status),
                typed: false,
            }),
        },
        Canned::Status { status, .. } => Ok(Wanted {
            class: Class::of(*status),
            typed: false,
        }),
        Canned::TransportError | Canned::Unknown => Err(NotComparable::NoStatus),
    }
}

/// The verdict on one replayed request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::suites::client_unit) enum Verdict {
    Accepted,
    Rejected(String),
}

/// Judges `answer` to a request of `kind` whose canned answer was `canned`.
pub(in crate::suites::client_unit) fn judge(
    kind: Kind,
    canned: &Canned,
    answer: &Answer,
) -> Verdict {
    let (status, body) = match answer {
        Answer::Status { status, body } => (*status, body),
        Answer::None(why) => return Verdict::Rejected(format!("no response: {why}")),
    };
    let described = || match body {
        AnswerBody::Typed(typed) => format!("{status} {}", typed.kind),
        AnswerBody::Named | AnswerBody::Generic => status.to_string(),
    };
    let unserved = matches!(status, 405 | 501) || (status == 404 && *body == AnswerBody::Generic);
    if unserved {
        return Verdict::Rejected(format!("route not served: {}", described()));
    }
    if status >= 500 {
        return Verdict::Rejected(format!("server error {}", described()));
    }
    let precondition = kind == Kind::Stateful && is_precondition(status, body, canned);
    // Why a canned answer is not compared is counted by `not_compared.rs`;
    // here only whether it is matters.
    match comparable(canned).ok() {
        Some(wanted) if Class::of(status) == wanted.class => {
            if wanted.typed && !matches!(body, AnswerBody::Typed(_)) {
                Verdict::Rejected(format!(
                    "error {} without the {{\"error\": {{\"type\"}}}} shape the client expects",
                    described()
                ))
            } else {
                Verdict::Accepted
            }
        }
        Some(_) if precondition => Verdict::Accepted,
        Some(Wanted {
            class: Class(class),
            ..
        }) => Verdict::Rejected(format!(
            "status {} where the client expects a {class}xx",
            described()
        )),
        None if status < 400 || precondition => Verdict::Accepted,
        None => Verdict::Rejected(format!("request shape rejected: {}", described())),
    }
}

/// Whether a 4xx is a precondition failure: a typed error of
/// [`PRECONDITIONS`]; a `mutationError` with at least one item, every item
/// of [`PRECONDITIONS`] (the hosted API wraps a mutation's precondition
/// failure so); or a 404 naming the missing resource where the test's
/// answer was a 404 too.
fn is_precondition(status: u16, body: &AnswerBody, canned: &Canned) -> bool {
    let listed = |found: &str| {
        PRECONDITIONS
            .iter()
            .any(|code| code.error_type() == Some(found))
    };
    match body {
        AnswerBody::Typed(typed) if ErrorCode::MutationError.error_type() == Some(&typed.kind) => {
            !typed.items.is_empty()
                && typed
                    .items
                    .iter()
                    .all(|item| item.as_deref().is_some_and(listed))
        }
        AnswerBody::Typed(typed) => listed(&typed.kind),
        AnswerBody::Named => status == 404 && matches!(canned, Canned::Status { status: 404, .. }),
        AnswerBody::Generic => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canned(status: u16, body: CannedBody) -> Canned {
        Canned::Status { status, body }
    }

    fn ok(status: u16) -> Canned {
        canned(status, CannedBody::Empty)
    }

    fn answer(status: u16, body: AnswerBody) -> Answer {
        Answer::Status { status, body }
    }

    fn typed(kind: &str) -> AnswerBody {
        wrapped(kind, &[])
    }

    fn wrapped(kind: &str, items: &[&str]) -> AnswerBody {
        AnswerBody::Typed(TypedError {
            kind: kind.to_owned(),
            items: items.iter().map(|item| Some((*item).to_owned())).collect(),
        })
    }

    fn accepted(kind: Kind, canned: &Canned, answer: &Answer) -> bool {
        judge(kind, canned, answer) == Verdict::Accepted
    }

    const EVERY_KIND: [Kind; 3] = [Kind::Stateless, Kind::Stateful, Kind::Stream];

    #[test]
    fn a_canned_success_needs_a_success_of_the_same_class() {
        for kind in EVERY_KIND {
            assert!(accepted(kind, &ok(200), &answer(200, AnswerBody::Generic)));
            assert!(accepted(kind, &ok(201), &answer(200, AnswerBody::Generic)));
            // A redirect is no success.
            assert!(!accepted(kind, &ok(200), &answer(302, AnswerBody::Generic)));
        }
        let bad = answer(400, typed("queryParseError"));
        assert!(!accepted(Kind::Stateless, &ok(200), &bad));
    }

    #[test]
    fn a_canned_error_with_a_body_is_compared_for_every_kind() {
        let lake = canned(400, CannedBody::Typed("queryParseError".into()));
        let boom = canned(400, CannedBody::Boom);
        for kind in EVERY_KIND {
            assert!(accepted(
                kind,
                &lake,
                &answer(400, typed("queryParseError"))
            ));
            // Any type: the shape is compared, never the canned body.
            assert!(accepted(kind, &lake, &answer(400, typed("httpBadRequest"))));
            assert!(
                !accepted(kind, &lake, &answer(400, AnswerBody::Named)),
                "{kind:?}"
            );
            assert!(
                !accepted(kind, &lake, &answer(200, AnswerBody::Generic)),
                "{kind:?}"
            );
            assert!(accepted(kind, &boom, &answer(400, AnswerBody::Named)));
            assert!(
                !accepted(kind, &boom, &answer(200, AnswerBody::Generic)),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn only_the_canned_answer_decides_what_is_not_compared() {
        let synthetic = |evidence| Err(NotComparable::Synthetic(evidence));
        // A stateless 4xx with a 2xx twin in the same state (`twins.rs`).
        assert_eq!(
            comparable(&Canned::Contradicted { status: 400 }),
            synthetic(Evidence::SuccessTwin)
        );
        // No twin: no body, or no shape the API sends.
        assert_eq!(comparable(&ok(400)), synthetic(Evidence::NoBody));
        assert_eq!(
            comparable(&canned(400, CannedBody::Unshaped)),
            synthetic(Evidence::NoShape)
        );
        assert_eq!(
            comparable(&canned(400, CannedBody::Message)),
            synthetic(Evidence::NoShape)
        );
        assert_eq!(comparable(&ok(401)), Err(NotComparable::Credentials));
        assert_eq!(comparable(&ok(403)), Err(NotComparable::Credentials));
        assert_eq!(comparable(&ok(429)), Err(NotComparable::SimulatedFault));
        assert_eq!(
            comparable(&canned(503, CannedBody::Boom)),
            Err(NotComparable::SimulatedFault)
        );
        assert_eq!(
            comparable(&Canned::TransportError),
            Err(NotComparable::NoStatus)
        );
        assert_eq!(comparable(&Canned::Unknown), Err(NotComparable::NoStatus));
        for kind in EVERY_KIND {
            for not_compared in [ok(400), ok(401), ok(503), Canned::Unknown] {
                assert!(accepted(
                    kind,
                    &not_compared,
                    &answer(200, AnswerBody::Generic)
                ));
            }
        }
    }

    #[test]
    fn a_twinned_404_answered_with_a_named_404_passes() {
        // A 404 is never contradicted by a twin (`twins.rs`): it stays a
        // canned 404 with its body and is compared on class, and a write
        // that meets a named 404 is a precondition failure besides.
        let twinned = canned(404, CannedBody::Boom);
        let named = answer(404, AnswerBody::Named);
        for kind in EVERY_KIND {
            assert!(accepted(kind, &twinned, &named), "{kind:?}");
        }
        assert!(accepted(Kind::Stateful, &ok(404), &named));
    }

    #[test]
    fn a_404_that_carries_a_message_is_compared_on_class() {
        // Rule 2: Media Library, playback info and Functions answer a
        // missing resource with a message in a shape of their own.
        let missing = canned(404, CannedBody::Message);
        for kind in EVERY_KIND {
            assert!(
                !accepted(kind, &missing, &answer(200, AnswerBody::Generic)),
                "{kind:?}"
            );
            assert!(
                accepted(kind, &missing, &answer(404, AnswerBody::Named)),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn unserved_routes_and_server_errors_are_rejected() {
        for kind in EVERY_KIND {
            for refusal in [
                answer(404, AnswerBody::Generic),
                answer(405, AnswerBody::Generic),
                answer(501, AnswerBody::Named),
                answer(500, AnswerBody::Generic),
            ] {
                assert!(!accepted(kind, &ok(200), &refusal));
                // Even where the test answered the same.
                assert!(!accepted(kind, &canned(404, CannedBody::Boom), &refusal));
            }
            assert!(!accepted(kind, &ok(200), &Answer::None("timeout".into())));
        }
    }

    #[test]
    fn a_named_404_is_a_precondition_only_for_a_stateful_request_the_test_also_answered_404() {
        let named = answer(404, AnswerBody::Named);
        assert!(accepted(Kind::Stateful, &ok(404), &named));
        assert!(!accepted(Kind::Stateless, &ok(404), &named));
        assert!(!accepted(Kind::Stateful, &ok(200), &named));
        // A canned 404 with a body is compared on class, for every kind.
        assert!(accepted(
            Kind::Stateless,
            &canned(404, CannedBody::Boom),
            &named
        ));
    }

    #[test]
    fn a_precondition_error_accepts_a_stateful_shape_only_by_the_typed_list() {
        for code in PRECONDITIONS {
            let found = answer(code.status().as_u16(), typed(code.error_type().unwrap()));
            assert!(accepted(Kind::Stateful, &ok(200), &found), "{code:?}");
            assert!(!accepted(Kind::Stateless, &ok(200), &found), "{code:?}");
        }
        let validation = typed(ErrorCode::Validation.error_type().unwrap());
        assert!(!accepted(
            Kind::Stateful,
            &ok(200),
            &answer(400, validation.clone())
        ));
        assert!(!accepted(
            Kind::Stateful,
            &ok(200),
            &answer(409, AnswerBody::Named)
        ));
        // A synthetic canned error is no licence for a validation error either.
        assert!(!accepted(
            Kind::Stateful,
            &ok(400),
            &answer(400, validation)
        ));
    }

    #[test]
    fn a_mutation_error_is_a_precondition_only_when_every_item_is_one() {
        let mutation = ErrorCode::MutationError.error_type().unwrap();
        let exists = ErrorCode::DocumentAlreadyExists.error_type().unwrap();
        let mismatch = ErrorCode::RevisionMismatch.error_type().unwrap();
        let missing = ErrorCode::DocumentNotFound.error_type().unwrap();
        let wrapped_precondition = answer(409, wrapped(mutation, &[exists, mismatch]));
        assert!(accepted(Kind::Stateful, &ok(200), &wrapped_precondition));
        assert!(!accepted(Kind::Stateless, &ok(200), &wrapped_precondition));
        // A missing document is no precondition, wrapped or not.
        let wrapped_missing = answer(404, wrapped(mutation, &[missing]));
        assert!(!accepted(Kind::Stateful, &ok(200), &wrapped_missing));
        let mixed = answer(409, wrapped(mutation, &[exists, missing]));
        assert!(!accepted(Kind::Stateful, &ok(200), &mixed));
        // No items: nothing says which state it met.
        assert!(!accepted(
            Kind::Stateful,
            &ok(200),
            &answer(400, typed(mutation))
        ));
        let untyped_item = AnswerBody::Typed(TypedError {
            kind: mutation.to_owned(),
            items: vec![None],
        });
        assert!(!accepted(
            Kind::Stateful,
            &ok(200),
            &answer(409, untyped_item)
        ));
    }

    #[test]
    fn every_precondition_is_a_lake_error_with_a_type() {
        for code in PRECONDITIONS {
            assert!(code.error_type().is_some(), "{code:?}");
            assert!(code.status().is_client_error(), "{code:?}");
        }
    }
}
