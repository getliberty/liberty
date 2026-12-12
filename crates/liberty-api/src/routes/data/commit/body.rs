//! A write request's JSON body, parsed once for `/data/mutate` and
//! `/data/actions` alike: on the request's thread up to
//! `WriteLimits::inline_plan_bytes`, on a blocking thread above.
//! Both paths use [`parse_json`] for the same 400s as ordinary JSON requests.

use axum::body::Bytes;
use liberty_core::WriteLimits;
use serde::de::DeserializeOwned;

use crate::error::ApiError;
use crate::extract::parse_json;

/// `body` parsed as `T`: O(body bytes).
pub(in crate::routes::data) async fn parse_body<T>(
    body: Bytes,
    limits: &WriteLimits,
) -> Result<T, ApiError>
where
    T: DeserializeOwned + Send + 'static,
{
    if body.len() <= limits.inline_plan_bytes {
        parse_json(&body)
    } else {
        tokio::task::spawn_blocking(move || parse_json(&body)).await?
    }
}

#[cfg(test)]
mod tests {
    use std::thread::{self, ThreadId};

    use axum::body::Body;
    use axum::extract::{FromRequest, Request};
    use serde::{Deserialize, Deserializer};

    use super::*;
    use crate::error::BadRequestKind;
    use crate::extract::JsonBody;

    struct ParsedOn(ThreadId);

    impl<'de> Deserialize<'de> for ParsedOn {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            <()>::deserialize(deserializer)?;
            Ok(Self(thread::current().id()))
        }
    }

    #[tokio::test]
    async fn only_bodies_above_the_inline_limit_leave_the_request_thread() {
        let limits = WriteLimits {
            inline_plan_bytes: b"null".len(),
            ..WriteLimits::DEFAULT
        };
        let request = thread::current().id();
        let ParsedOn(inline) = parse_body(Bytes::from_static(b"null"), &limits)
            .await
            .unwrap();
        let ParsedOn(blocking) = parse_body(Bytes::from_static(b"null "), &limits)
            .await
            .unwrap();
        assert_eq!(inline, request);
        assert_ne!(blocking, request);
    }

    fn bad_request(error: ApiError) -> (BadRequestKind, String) {
        let ApiError::BadRequest { kind, description } = error else {
            panic!("expected a bad request, got {error:?}");
        };
        (kind, description)
    }

    #[tokio::test]
    async fn commit_json_failures_match_the_extractor_on_both_threads() {
        let invalid = BadRequestKind::HttpInvalidRequestBody {
            body_truncated: false,
        };
        for (body, expected) in [
            ("!", invalid),
            (" ", invalid),
            ("false", BadRequestKind::HttpBadRequest),
        ] {
            let request = Request::new(Body::from(body));
            let error = JsonBody::<u8>::from_request(request, &())
                .await
                .unwrap_err();
            let extracted = bad_request(error);
            assert_eq!(extracted.0, expected);
            for inline_plan_bytes in [body.len(), body.len() - 1] {
                let limits = WriteLimits {
                    inline_plan_bytes,
                    ..WriteLimits::DEFAULT
                };
                let error = parse_body::<u8>(Bytes::from_static(body.as_bytes()), &limits)
                    .await
                    .unwrap_err();
                assert_eq!(bad_request(error), extracted);
            }
        }
    }
}
