//! The sides of a changed document a caller may see
//! ([`ReadAccess::visible_sides`]): the one read-grant check of a change,
//! for listeners (live and resumed; a side the caller may not read never
//! reaches `before()`/`after()` or an event) and the webhook worker (a hook
//! is the project's own configuration: [`ReadAccess::All`]). Human review:
//! auth.

use liberty_groq::Value;

use super::ReadAccess;

/// Whether a change crossed the caller's read-grant boundary, so that its
/// raw log parts (`previousRev`, effects, mutations) would show the side
/// the caller may not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantBoundary {
    /// Every side that exists is readable.
    None,
    /// It existed before, unreadable, and is readable after: present it
    /// as a create.
    DeniedToAllowed,
    /// It was readable before and exists after, unreadable: present it as
    /// a delete.
    AllowedToDenied,
}

/// The sides of a change a caller may see: `None` where the document did
/// not exist or the caller may not read it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisibleSides<'a> {
    /// The document before, if readable.
    pub before: Option<&'a Value>,
    /// The document after, if readable.
    pub after: Option<&'a Value>,
    /// The boundary the change crossed.
    pub boundary: GrantBoundary,
}

impl ReadAccess {
    /// The sides of document `id`'s change (`before`, `after`: `None`
    /// where it did not exist) this access may see; `None` when it may see
    /// neither. Public access decides on the stored id; a filtered grant
    /// evaluates each side once. O(1), or one grant evaluation per side.
    pub fn visible_sides<'a>(
        &self,
        id: &str,
        before: Option<&'a Value>,
        after: Option<&'a Value>,
    ) -> Result<Option<VisibleSides<'a>>, liberty_groq::Error> {
        let readable = |side: Option<&'a Value>| -> Result<Option<&'a Value>, liberty_groq::Error> {
            match side {
                Some(body) if self.evaluate_doc(id, body)? => Ok(Some(body)),
                Some(_) | None => Ok(None),
            }
        };
        let (shown_before, shown_after) = (readable(before)?, readable(after)?);
        if shown_before.is_none() && shown_after.is_none() {
            return Ok(None);
        }
        let boundary = if before.is_some() && shown_before.is_none() {
            GrantBoundary::DeniedToAllowed
        } else if after.is_some() && shown_after.is_none() {
            GrantBoundary::AllowedToDenied
        } else {
            GrantBoundary::None
        };
        Ok(Some(VisibleSides {
            before: shown_before,
            after: shown_after,
            boundary,
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use liberty_groq::{Value, parse};
    use serde_json::json;

    use super::GrantBoundary;
    use crate::documents::{ReadAccess, ReadGrant};

    fn granted(filter: &str) -> ReadAccess {
        let query = Arc::new(parse(filter).unwrap());
        ReadAccess::Granted(ReadGrant::from_compiled(
            None,
            false,
            vec![(filter.to_owned(), query)],
            liberty_groq::Caller::default(),
        ))
    }

    fn doc(visible: bool) -> Value {
        Value::from(json!({"_id": "p1", "visible": visible}))
    }

    /// (before readable, after readable, boundary) for each pair of sides.
    #[test]
    fn a_change_shows_the_readable_sides_and_the_boundary_it_crossed() {
        let access = granted("visible == true");
        let (shown, hidden) = (doc(true), doc(false));
        let cases = [
            (
                Some(&shown),
                Some(&shown),
                Some((true, true, GrantBoundary::None)),
            ),
            (None, Some(&shown), Some((false, true, GrantBoundary::None))),
            (Some(&shown), None, Some((true, false, GrantBoundary::None))),
            (
                Some(&hidden),
                Some(&shown),
                Some((false, true, GrantBoundary::DeniedToAllowed)),
            ),
            (
                Some(&shown),
                Some(&hidden),
                Some((true, false, GrantBoundary::AllowedToDenied)),
            ),
            (Some(&hidden), Some(&hidden), None),
            (None, Some(&hidden), None),
        ];
        for (before, after, expected) in cases {
            let sides = access.visible_sides("p1", before, after).unwrap();
            let found = sides.map(|s| (s.before.is_some(), s.after.is_some(), s.boundary));
            assert_eq!(found, expected, "{before:?} -> {after:?}");
        }
    }

    #[test]
    fn every_side_is_visible_to_all_and_public_access_reads_the_stored_id() {
        let body = doc(false);
        let all = ReadAccess::All.visible_sides("drafts.p1", Some(&body), Some(&body));
        let all = all.unwrap().unwrap();
        assert_eq!((all.before, all.after), (Some(&body), Some(&body)));
        let public = ReadAccess::PublicRootIds;
        assert!(
            public
                .visible_sides("drafts.p1", Some(&body), None)
                .unwrap()
                .is_none()
        );
        assert!(
            public
                .visible_sides("p1", None, Some(&body))
                .unwrap()
                .is_some()
        );
    }
}
