//! `present(stored_id, doc, &Perspective)`: the only code that shapes a
//! presented document (`_id` rewrite, `_originalId`) (task R2). The stored
//! body is parsed into the value it shapes by [`super::parse`].

use std::sync::Arc;

use liberty_core::{DocumentId, Perspective};
use liberty_groq::Value;

use super::keys::{ID, ORIGINAL_ID, shared};
use super::rank::Shape;
use crate::error::StoreError;

/// The document `perspective` presents for the stored document `doc` with
/// id `stored_id`: unchanged in `raw` and `published`; in an overlay, `_id`
/// becomes the base id and `_originalId` the stored id. Does not decide
/// *whether* the document is presented (that is the overlay's job).
pub fn present(
    stored_id: &str,
    doc: Value,
    perspective: &Perspective,
) -> Result<Value, StoreError> {
    Shape::of(perspective).present(stored_id, doc)
}

impl Shape {
    /// [`present`] with the perspective compiled. `O(1)` amortised: the
    /// freshly parsed object is not shared, so it is changed in place.
    pub(crate) fn present(&self, stored_id: &str, doc: Value) -> Result<Value, StoreError> {
        if !matches!(self, Self::Overlay(_)) {
            return Ok(doc);
        }
        let id = stored_id
            .parse::<DocumentId>()
            .map_err(|error| invalid(stored_id, &error.to_string()))?;
        let Value::Object(mut attributes) = doc else {
            return Err(invalid(stored_id, "the body is not an object"));
        };
        let object = Arc::make_mut(&mut attributes);
        object.insert(shared(ID), Value::string(id.base()));
        object.insert(shared(ORIGINAL_ID), Value::string(stored_id));
        Ok(Value::Object(attributes))
    }
}

/// The error for the stored document `id` whose body is not what it must
/// be.
pub(super) fn invalid(id: &str, reason: &str) -> StoreError {
    StoreError::InvalidDocument {
        id: id.to_owned(),
        reason: reason.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use liberty_core::Perspective;
    use liberty_groq::Value;
    use serde_json::json;

    use super::present;

    #[test]
    fn overlays_rewrite_ids_in_place() {
        let doc = Value::from(json!({"_id": "drafts.a", "t": 1}));
        let drafts = present("drafts.a", doc.clone(), &Perspective::Drafts).unwrap();
        assert_eq!(
            drafts.to_json(),
            json!({"_id": "a", "t": 1, "_originalId": "drafts.a"})
        );
        assert_eq!(
            present("drafts.a", doc.clone(), &Perspective::Raw).unwrap(),
            doc
        );
        assert!(present("bad id", doc, &Perspective::Drafts).is_err());
    }
}
