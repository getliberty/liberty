//! The project id: the first label of `<projectId>.<apiHost>`.

use nutype::nutype;

pub(crate) const MAX_LEN: usize = 32;

/// The characters of a project id, as a regular-expression class.
#[cfg_attr(
    not(feature = "schemars"),
    expect(dead_code, reason = "read by the JSON Schemas only")
)]
pub(crate) const CLASS: &str = "a-z0-9";

/// A Sanity project id: 1 to 32 characters of `[a-z0-9]`.
///
/// Parsing lowercases ASCII letters only, because host names are
/// case-insensitive in ASCII alone: a non-ASCII character is refused, never
/// folded, so each project has exactly one set of spellings (RFC 4343).
#[nutype(
    sanitize(with = ascii_lowercase),
    validate(with = validate, error = ProjectIdError),
    derive(
        Debug,
        Clone,
        PartialEq,
        Eq,
        PartialOrd,
        Ord,
        Hash,
        AsRef,
        Borrow,
        Display,
        FromStr,
        TryFrom,
        Serialize,
        Deserialize
    )
)]
pub struct ProjectId(String);

/// Why a string is not a valid [`ProjectId`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProjectIdError {
    /// The id is the empty string.
    #[error("project id must not be empty")]
    Empty,
    /// The id is longer than 32 characters.
    #[error("project id must be at most {MAX_LEN} characters")]
    TooLong,
    /// The id contains something other than `a-z` and `0-9`.
    #[error("project id may only contain a-z and 0-9, found {0:?}")]
    InvalidCharacter(char),
}

fn ascii_lowercase(mut id: String) -> String {
    id.make_ascii_lowercase();
    id
}

fn validate(id: &str) -> Result<(), ProjectIdError> {
    if id.is_empty() {
        return Err(ProjectIdError::Empty);
    }
    if id.len() > MAX_LEN {
        return Err(ProjectIdError::TooLong);
    }
    match id.chars().find(|c| !matches!(c, 'a'..='z' | '0'..='9')) {
        Some(bad) => Err(ProjectIdError::InvalidCharacter(bad)),
        None => Ok(()),
    }
}

impl ProjectId {
    /// The id as text.
    pub fn as_str(&self) -> &str {
        self.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowercases_input() {
        assert_eq!(
            "E2EProj1".parse::<ProjectId>().unwrap().as_str(),
            "e2eproj1"
        );
    }

    #[test]
    fn rejects_empty_long_and_invalid() {
        assert_eq!("".parse::<ProjectId>(), Err(ProjectIdError::Empty));
        assert_eq!(
            "a".repeat(33).parse::<ProjectId>(),
            Err(ProjectIdError::TooLong)
        );
        assert!("a".repeat(32).parse::<ProjectId>().is_ok());
        assert_eq!(
            "bad_id".parse::<ProjectId>(),
            Err(ProjectIdError::InvalidCharacter('_'))
        );
        assert_eq!(
            "a.b".parse::<ProjectId>(),
            Err(ProjectIdError::InvalidCharacter('.'))
        );
    }

    /// Unicode case mapping relates each to ASCII (KELVIN SIGN lowercases to
    /// `k`, LONG S uppercases to `S`, DOTTED CAPITAL I lowercases to `i` and a
    /// combining dot): a Unicode fold would let a second spelling address a
    /// project.
    #[test]
    fn refuses_characters_that_unicode_case_folds_to_ascii() {
        for (input, bad) in [
            ("\u{212A}p1", '\u{212A}'),
            ("p\u{17F}1", '\u{17F}'),
            ("\u{130}d", '\u{130}'),
        ] {
            assert_eq!(
                input.parse::<ProjectId>(),
                Err(ProjectIdError::InvalidCharacter(bad)),
                "{input:?}"
            );
        }
    }

    #[test]
    fn serde_is_a_validated_string() {
        let id: ProjectId = serde_json::from_str("\"Abc1\"").unwrap();
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"abc1\"");
        assert!(serde_json::from_str::<ProjectId>("\"a-b\"").is_err());
    }
}
