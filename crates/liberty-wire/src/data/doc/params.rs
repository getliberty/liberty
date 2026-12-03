//! URL parameters of `GET /v{v}/data/doc/{dataset}/{ids}`. The endpoint refuses every parameter it does not
//! know, `perspective` included.

use crate::data::param::ParamError;
use crate::data::param::scalar::{Bare, UnknownNames, flag, once};

/// The parsed URL parameters of a doc request.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DocParams {
    /// `includeAllVersions`: also every draft and version of each
    /// requested published id.
    pub include_all_versions: bool,
    /// `excludeContent=true`: `documents: null`, only `omitted`.
    pub exclude_content: bool,
    /// `tag` (at most once).
    pub tag: Option<String>,
}

/// Whether the API version knows `includeAllVersions` (it is an unknown
/// parameter before release versions exist).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllVersionsParam {
    /// Accepted.
    Known,
    /// Refused as an unknown parameter.
    Unknown,
}

impl DocParams {
    /// Parses the URL query string's `(name, value)` pairs, in order.
    /// Value errors are reported first, in request order; then every
    /// unknown name at once.
    pub fn parse(
        pairs: &[(String, String)],
        versions: AllVersionsParam,
    ) -> Result<Self, ParamError> {
        let mut parsed = Self::default();
        let mut exclude_content = None;
        let mut include_all_versions = None;
        let mut unknown = UnknownNames::default();
        for (name, value) in pairs {
            match name.as_str() {
                "includeAllVersions" if versions == AllVersionsParam::Known => {
                    let value = flag("includeAllVersions", value, Bare::True)?;
                    once(&mut include_all_versions, "includeAllVersions", value)?;
                }
                "excludeContent" => {
                    let value = flag("excludeContent", value, Bare::Refused)?;
                    once(&mut exclude_content, "excludeContent", value)?;
                }
                "tag" => once(&mut parsed.tag, "tag", value.clone())?,
                _ => unknown.push(name),
            }
        }
        unknown.refuse()?;
        parsed.include_all_versions = include_all_versions == Some(true);
        parsed.exclude_content = exclude_content == Some(true);
        Ok(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(list: &[(&str, &str)], versions: AllVersionsParam) -> Result<DocParams, ParamError> {
        let pairs: Vec<_> = list
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        DocParams::parse(&pairs, versions)
    }

    #[test]
    fn parses_flags_and_tag() {
        let parsed = parse(
            &[
                ("tag", "t"),
                ("includeAllVersions", ""),
                ("excludeContent", "true"),
            ],
            AllVersionsParam::Known,
        )
        .unwrap();
        assert_eq!(
            parsed,
            DocParams {
                include_all_versions: true,
                exclude_content: true,
                tag: Some("t".into())
            }
        );
    }

    #[test]
    fn unknown_names_are_listed_in_order() {
        assert_eq!(
            parse(
                &[("perspective", "raw"), ("tag", "t"), ("x", "1")],
                AllVersionsParam::Known
            ),
            Err(ParamError::Unknown(vec!["perspective".into(), "x".into()]))
        );
        assert_eq!(
            parse(&[("includeAllVersions", "true")], AllVersionsParam::Unknown),
            Err(ParamError::Unknown(vec!["includeAllVersions".into()]))
        );
    }

    #[test]
    fn exclude_content_needs_a_boolean_and_tag_occurs_once() {
        assert_eq!(
            parse(&[("excludeContent", "")], AllVersionsParam::Known),
            Err(ParamError::MissingValue {
                name: "excludeContent"
            })
        );
        assert!(matches!(
            parse(&[("excludeContent", "yes")], AllVersionsParam::Known),
            Err(ParamError::NotBoolean { .. })
        ));
        assert_eq!(
            parse(&[("tag", "a"), ("tag", "b")], AllVersionsParam::Known),
            Err(ParamError::Repeated { name: "tag" })
        );
    }
}
