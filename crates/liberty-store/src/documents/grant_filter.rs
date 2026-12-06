//! Exact document-level read-grant filtering on [`ReadAccess`].
//!
//! Pushdown SQL is an accelerator that may return a superset of allowed rows;
//! every read path (query scan, `->` lookup, `/data/doc`, perspective overlay,
//! history reads) enforces [`ReadAccess::allows_doc`] (or
//! [`ReadAccess::allows_json_body`]) as the exact residual filter so an
//! ungranted document can never be returned.

use liberty_groq::Value;
use liberty_value::Value as DocValue;

use super::ReadAccess;
use crate::error::StoreError;

impl ReadAccess {
    /// Whether checking this access requires inspecting the document body
    /// (true only for a filtered [`ReadGrant`](super::ReadGrant)).
    pub fn needs_body(&self) -> bool {
        match self {
            Self::All | Self::PublicRootIds | Self::Nothing => false,
            Self::Granted(grant) => !grant.is_allow_all() && !grant.is_deny_all(),
        }
    }

    /// Sound ID-only pre-filter: returns `false` only when `id` alone proves
    /// no document with that id can ever satisfy this access.
    ///
    /// Never sufficient on its own for a filtered grant — callers must still
    /// enforce [`allows_doc`](Self::allows_doc) once the document body is
    /// available.
    pub fn may_allow_id(&self, id: &str) -> bool {
        match self {
            Self::Granted(grant) => grant.may_allow_id(id),
            Self::All | Self::PublicRootIds | Self::Nothing => self.allows(id),
        }
    }

    /// Exact visibility decision for stored document `doc` (with stored id
    /// `id`) before perspective presentation.
    pub fn allows_doc(&self, id: &str, doc: &Value) -> Result<bool, StoreError> {
        self.evaluate_doc(id, doc)
            .map_err(|error| StoreError::InvalidDocument {
                id: id.to_owned(),
                reason: format!("read grant evaluation failed: {error}"),
            })
    }

    /// The same visibility decision as [`Self::allows_doc`], preserving the
    /// evaluator error for live and replayed filters. Only grants inspect
    /// the body. Public access depends on the stored id before projection.
    #[inline]
    pub fn evaluate_doc(&self, id: &str, doc: &Value) -> Result<bool, liberty_groq::Error> {
        match self {
            Self::Granted(grant) => grant.allows_doc(doc),
            Self::All | Self::PublicRootIds | Self::Nothing => Ok(self.allows(id)),
        }
    }

    /// Exact visibility decision for a stored JSON document `body` with stored
    /// id `id`. Skips JSON parsing completely when [`needs_body`](Self::needs_body)
    /// is `false`.
    pub fn allows_json_body(&self, id: &str, body: &str) -> Result<bool, StoreError> {
        if !self.needs_body() {
            return Ok(self.allows(id));
        }
        if !self.may_allow_id(id) {
            return Ok(false);
        }
        let json: serde_json::Value =
            serde_json::from_str(body).map_err(|error| StoreError::InvalidStoredValue {
                column: "documents.body",
                value: id.to_owned(),
                reason: error.to_string(),
            })?;
        self.allows_doc(id, &Value::from(json))
    }

    /// Exact visibility decision for a stored [`liberty_value::Value`]
    /// document (used by history reconstruction, write-path copy/selection
    /// guards, and `returnDocuments=true` response filtering). Skips conversion
    /// completely when [`needs_body`](Self::needs_body) is `false`.
    pub fn allows_stored_value(&self, id: &str, doc: &DocValue) -> Result<bool, StoreError> {
        if !self.needs_body() {
            return Ok(self.allows(id));
        }
        if !self.may_allow_id(id) {
            return Ok(false);
        }
        self.allows_doc(id, &Value::from(doc))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use liberty_groq::{Constraint, PathPattern, Value, parse};
    use serde_json::json;

    use crate::documents::{ReadAccess, ReadGrant};

    fn grant_for(filter: &str, constraint: Option<Constraint>, exact: bool) -> ReadAccess {
        let query = Arc::new(parse(filter).unwrap());
        ReadAccess::Granted(ReadGrant::from_compiled(
            constraint,
            exact,
            vec![(filter.to_owned(), query)],
            liberty_groq::Caller::default(),
        ))
    }

    #[test]
    fn filtered_grant_checks_body_and_pre_filters_ids() {
        let drafts_only = grant_for(
            r#"_id in path("drafts.**")"#,
            Some(Constraint::IdMatches(Arc::new(PathPattern::new(
                "drafts.**",
            )))),
            true,
        );
        assert!(drafts_only.needs_body());
        assert!(!drafts_only.allows("drafts.a"));
        assert!(drafts_only.may_allow_id("drafts.a"));
        assert!(!drafts_only.may_allow_id("a"));

        let draft = Value::from(json!({"_id": "drafts.a", "_type": "post"}));
        let published = Value::from(json!({"_id": "a", "_type": "post"}));
        assert!(drafts_only.allows_doc("drafts.a", &draft).unwrap());
        assert!(!drafts_only.allows_doc("a", &published).unwrap());
        assert!(
            drafts_only
                .allows_json_body("drafts.a", r#"{"_id":"drafts.a","_type":"post"}"#)
                .unwrap()
        );
        assert!(
            !drafts_only
                .allows_json_body("a", r#"{"_id":"a","_type":"post"}"#)
                .unwrap()
        );
    }

    #[test]
    fn residual_grant_evaluates_exact_groq_filter() {
        let tagged = grant_for(r#""open" in tags"#, None, false);
        assert!(tagged.needs_body());
        assert!(tagged.may_allow_id("any-id"));

        let allowed = Value::from(json!({"_id": "p1", "tags": ["open", "news"]}));
        let denied = Value::from(json!({"_id": "p2", "tags": ["secret"]}));
        assert!(tagged.allows_doc("p1", &allowed).unwrap());
        assert!(!tagged.allows_doc("p2", &denied).unwrap());
    }
}
