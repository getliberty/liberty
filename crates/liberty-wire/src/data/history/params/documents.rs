//! `GET /v{v}/data/history/{dataset}/documents/{ids}` URL parameters: which point of the documents' history.

use liberty_core::{Rev, Timestamp};

use crate::data::param::ParamError;
use crate::data::param::scalar::{Bare, UnknownNames, flag, once, typed};

/// The point a documents request reads; exactly one of `revision`, `time`
/// and `lastRevision=true`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentsPoint {
    /// `revision`: right after the transaction that wrote this `_rev`.
    Revision(Rev),
    /// `time`: at the last transaction committed at or before it.
    Time(Timestamp),
    /// `lastRevision=true`: the last revision, also of a deleted document.
    LastRevision,
}

/// The parsed URL parameters of a documents request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentsParams {
    /// Which point.
    pub point: DocumentsPoint,
    /// `tag` (at most once).
    pub tag: Option<String>,
}

/// The parameters that name a point, for the refusals.
const POINT_PARAMS: &[&str] = &["revision", "time", "lastRevision"];

impl DocumentsParams {
    /// Parses the URL query string's `(name, value)` pairs, in order. No
    /// point, or more than one, is [`ParamError::NotOneOf`]; unknown names
    /// are reported after value errors.
    pub fn parse(pairs: &[(String, String)]) -> Result<Self, ParamError> {
        let mut points = Vec::new();
        let mut tag = None;
        let mut unknown = UnknownNames::default();
        for (name, value) in pairs {
            match name.as_str() {
                "revision" => points.push(DocumentsPoint::Revision(typed("revision", value)?)),
                "time" => points.push(DocumentsPoint::Time(typed("time", value)?)),
                "lastRevision" => {
                    if flag("lastRevision", value, Bare::True)? {
                        points.push(DocumentsPoint::LastRevision);
                    }
                }
                "tag" => once(&mut tag, "tag", value.clone())?,
                _ => unknown.push(name),
            }
        }
        unknown.refuse()?;
        match points.len() {
            1 => Ok(Self {
                point: points.remove(0),
                tag,
            }),
            given => Err(ParamError::NotOneOf {
                names: POINT_PARAMS,
                given,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(list: &[(&str, &str)]) -> Result<DocumentsParams, ParamError> {
        let pairs: Vec<_> = list
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        DocumentsParams::parse(&pairs)
    }

    #[test]
    fn exactly_one_point() {
        let revision = parse(&[("revision", "tx1"), ("tag", "t")]).unwrap();
        assert_eq!(
            revision.point,
            DocumentsPoint::Revision("tx1".parse().unwrap())
        );
        assert_eq!(
            parse(&[("lastRevision", "true")]).unwrap().point,
            DocumentsPoint::LastRevision
        );
        assert!(matches!(
            parse(&[("time", "2026-12-02T10:00:00Z")]).unwrap().point,
            DocumentsPoint::Time(_)
        ));
        for (refused, given) in [
            (&[][..], 0),
            (&[("revision", "tx1"), ("time", "2026-12-02T10:00:00Z")], 2),
            (&[("revision", "tx1"), ("lastRevision", "true")], 2),
        ] {
            assert_eq!(
                parse(refused).unwrap_err(),
                ParamError::NotOneOf {
                    names: POINT_PARAMS,
                    given
                },
                "{refused:?}"
            );
        }
        assert_eq!(
            parse(&[]).unwrap_err().to_string(),
            "exactly one of revision, time, lastRevision is required, got 0"
        );
    }
}
