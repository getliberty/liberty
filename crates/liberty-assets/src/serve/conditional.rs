//! [`Conditional`]: the conditional request headers of an asset request,
//! typed, and their evaluation against an asset's validators (RFC 9110
//! §13). Every function is O(1) in the request size.

use std::time::SystemTime;

use headers::{ETag, Header, LastModified};

use super::headers::raw_value;

/// The conditional request headers, parsed. RFC 9110 §13.2.2 evaluates
/// them in this order: `If-Match` (else `If-Unmodified-Since`) can fail
/// with 412, `If-None-Match` (else `If-Modified-Since`) answers 304, and
/// `If-Range` decides whether `Range` applies.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Conditional {
    /// `If-Match`.
    pub if_match: Option<headers::IfMatch>,
    /// `If-Unmodified-Since`.
    pub if_unmodified_since: Option<headers::IfUnmodifiedSince>,
    /// `If-None-Match`.
    pub if_none_match: Option<headers::IfNoneMatch>,
    /// `If-Modified-Since`.
    pub if_modified_since: Option<headers::IfModifiedSince>,
    /// `If-Range`: the range applies only while the client's copy is current.
    pub if_range: Option<headers::IfRange>,
}

impl Conditional {
    /// Whether a precondition fails, so the answer is 412 (RFC 9110
    /// §13.1.1, §13.1.4): `If-Match` with strong comparison; only without
    /// it, `If-Unmodified-Since`, which is ignored when the representation
    /// has no `Last-Modified`.
    pub(super) fn precondition_fails(
        &self,
        etag: &ETag,
        last_modified: Option<SystemTime>,
    ) -> bool {
        if let Some(if_match) = &self.if_match {
            return !if_match.precondition_passes(etag);
        }
        match (&self.if_unmodified_since, last_modified) {
            (Some(since), Some(modified)) => !since.precondition_passes(modified),
            _ => false,
        }
    }

    /// Whether the client's copy is current, so the answer is 304.
    ///
    /// RFC 9110 §13.2.2: `If-None-Match` is evaluated first with weak
    /// comparison and, when present, `If-Modified-Since` is ignored.
    pub(super) fn is_not_modified(&self, etag: &ETag, last_modified: Option<SystemTime>) -> bool {
        if let Some(none_match) = &self.if_none_match {
            return !none_match.precondition_passes(etag);
        }
        match (&self.if_modified_since, last_modified) {
            (Some(since), Some(modified)) => !since.is_modified(modified),
            _ => false,
        }
    }

    /// Whether a `Range` header may be honoured: no `If-Range`, or the
    /// client's validator still matches (RFC 9110 section 13.1.5): a strong
    /// `ETag` comparison, or a date equal to `Last-Modified`.
    pub(super) fn range_applies(&self, etag: &ETag, last_modified: Option<SystemTime>) -> bool {
        let Some(if_range) = &self.if_range else {
            return true;
        };
        let Some(value) = raw_value(if_range) else {
            return false;
        };
        if value.as_bytes().first() == Some(&b'"') || value.as_bytes().starts_with(b"W/") {
            return !if_range.is_modified(Some(etag), None);
        }
        // A date validator must equal `Last-Modified` exactly: the client's
        // copy is the representation only if it has this very version.
        let Some(modified) = last_modified else {
            return false;
        };
        // A value that does not parse as a date cannot confirm anything,
        // so the range is ignored and the whole body is served.
        LastModified::decode(&mut std::iter::once(&value))
            .is_ok_and(|since| since == LastModified::from(modified))
    }
}
