//! The request id a span or log line may carry (plan §5, attribute
//! `liberty.request.id`): the client's `x-request-id` when it is at most
//! [`MAX_LEN`] visible ASCII characters, else [`INVALID`], so a header can
//! neither inject a line break into a log nor grow an exported attribute.
//! The one home of that rule: the request span uses it today, OBS-3's
//! request telemetry reuses it.

use http::HeaderValue;

/// The longest request id that is recorded as given.
pub(crate) const MAX_LEN: usize = 128;

/// What is recorded in place of an id that breaks the rule.
pub(crate) const INVALID: &str = "[invalid]";

/// The id to record for the `x-request-id` header `value`: the value
/// itself, borrowed, when it follows the rule, else [`INVALID`]. `O(n)` in
/// the header's length, no allocation.
pub(crate) fn recorded(value: &HeaderValue) -> &str {
    // `to_str` refuses bytes outside visible ASCII, space and tab; the
    // rule refuses those too, so a refusal is an invalid id, not an error.
    let given = value
        .to_str()
        .ok()
        .filter(|id| id.len() <= MAX_LEN && id.bytes().all(|byte| byte.is_ascii_graphic()));
    match given {
        Some(id) => id,
        None => INVALID,
    }
}

#[cfg(test)]
mod tests {
    use http::HeaderValue;

    use super::{INVALID, MAX_LEN, recorded};

    #[test]
    fn an_id_of_visible_ascii_up_to_128_is_recorded_as_given() {
        let longest = "a".repeat(MAX_LEN);
        for id in ["4bf92f35-77b3-4da6", "req_~!#", longest.as_str()] {
            assert_eq!(recorded(&HeaderValue::from_str(id).unwrap()), id);
        }
    }

    #[test]
    fn invalid_request_id_logged_as_invalid() {
        let too_long = "a".repeat(MAX_LEN + 1);
        let invalid = [
            HeaderValue::from_str(&too_long).unwrap(),
            HeaderValue::from_static("has space"),
            HeaderValue::from_static("tab\tinside"),
            HeaderValue::from_bytes(b"id-\xc3\xa9").unwrap(),
        ];
        for value in &invalid {
            assert_eq!(recorded(value), INVALID, "{value:?}");
        }
    }
}
