//! Document ids, parsed into the published id they belong to and which
//! variant of that document they name.
//!
//! `drafts.<id>` is the draft, `versions.<releaseId>.<id>` the version in a
//! release, anything else the published document (system ids such as
//! `_.releases.<releaseId>` included).

use std::borrow::Cow;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::str::FromStr;

use serde_with::{DeserializeFromStr, SerializeDisplay};

use super::release::{ReleaseId, ReleaseIdError};
use super::segment_char::is_segment_char;

/// The longest id, in characters (all ASCII, so also bytes).
pub(crate) const MAX_LEN: usize = 128;
/// The prefix of a draft id: `drafts.<base>`.
pub const DRAFTS_PREFIX: &str = "drafts.";
/// The prefix of a version id: `versions.<release>.<base>`.
pub const VERSIONS_PREFIX: &str = "versions.";

/// Which variant of a document an id names.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DocumentVariant {
    /// The published document: the id is the base id itself.
    Published,
    /// The draft: `drafts.<base>`.
    Draft,
    /// The version in a release: `versions.<release>.<base>`.
    Version(ReleaseId),
}

impl DocumentVariant {
    /// The prefix that turns a base id into this variant's id: `""`,
    /// `drafts.` or `versions.<release>.`.
    pub fn id_prefix(&self) -> String {
        IdPrefix(self).to_string()
    }
}

/// A document id (`_id`), validated as `@sanity/client` does
/// (`^[a-z0-9_][a-z0-9_.-]{0,127}$`, case-insensitive, no `..`) and split
/// into its base (published) id and [`DocumentVariant`].
#[derive(Debug, Clone, PartialEq, Eq, SerializeDisplay, DeserializeFromStr)]
pub struct DocumentId {
    base: String,
    variant: DocumentVariant,
}

/// Why a string is not a valid [`DocumentId`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DocumentIdError {
    /// The id is the empty string.
    #[error("document id must not be empty")]
    Empty,
    /// The id is longer than 128 characters.
    #[error("document id must be at most {MAX_LEN} characters")]
    TooLong,
    /// The first character is not a letter, digit or `_`.
    #[error("document id must start with a letter, digit or `_`, found {0:?}")]
    InvalidStart(char),
    /// A later character is not a letter, digit, `_`, `.` or `-`.
    #[error("document id may only contain letters, digits, `_`, `.` and `-`, found {0:?}")]
    InvalidCharacter(char),
    /// The id contains `..`.
    #[error("document id must not contain `..`")]
    EmptySegment,
    /// `drafts.` or `versions.<release>.` with nothing after it.
    #[error("document id has a drafts or versions prefix but no base id")]
    MissingBase,
    /// The `<release>` of `versions.<release>.<id>` is invalid.
    #[error("invalid release in version id: {0}")]
    InvalidRelease(#[from] ReleaseIdError),
}

impl DocumentId {
    /// The published id `base`, for callers in `id` whose text satisfies
    /// the id rules by construction (an asset id: `image-`/`file-`, hex,
    /// digits, `x`, and a bounded `[a-z0-9]` extension; property-tested
    /// against `FromStr` in `tests/it/asset_id.rs`).
    pub(in crate::id) fn from_valid_base(base: String) -> Self {
        Self {
            base,
            variant: DocumentVariant::Published,
        }
    }

    /// The published id this id belongs to.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// Which variant of the document this id names.
    pub fn variant(&self) -> &DocumentVariant {
        &self.variant
    }

    /// The variant an id starting with `prefix` (ending in `.`, such as
    /// `drafts.` or `versions.rA.`) names, checked as the start of an id:
    /// a generated part (letters, digits, `-`) completes it.
    pub fn prefix_variant(prefix: &str) -> Result<DocumentVariant, DocumentIdError> {
        Ok(format!("{prefix}x").parse::<Self>()?.variant)
    }

    /// The id of the published document.
    #[must_use]
    pub fn published(&self) -> Self {
        self.with_variant(DocumentVariant::Published)
    }

    /// The id of the draft.
    #[must_use]
    pub fn draft(&self) -> Self {
        self.with_variant(DocumentVariant::Draft)
    }

    /// The id of the version in `release`.
    #[must_use]
    pub fn version(&self, release: ReleaseId) -> Self {
        self.with_variant(DocumentVariant::Version(release))
    }

    /// The id of the draft, or [`DocumentIdError::TooLong`] when
    /// `drafts.<base>` is longer than 128 characters.
    pub fn try_draft(&self) -> Result<Self, DocumentIdError> {
        self.with_variant(DocumentVariant::Draft).checked_len()
    }

    /// The id of the version in `release`, or [`DocumentIdError::TooLong`]
    /// when `versions.<release>.<base>` is longer than 128 characters.
    pub fn try_version(&self, release: ReleaseId) -> Result<Self, DocumentIdError> {
        self.with_variant(DocumentVariant::Version(release))
            .checked_len()
    }

    /// `self`, if its text fits the length limit. The base and a release
    /// id hold only id characters and no `..`, so length is the only rule a
    /// variant change can break. O(1).
    fn checked_len(self) -> Result<Self, DocumentIdError> {
        let prefix = match &self.variant {
            DocumentVariant::Published => 0,
            DocumentVariant::Draft => DRAFTS_PREFIX.len(),
            DocumentVariant::Version(release) => VERSIONS_PREFIX.len() + release.as_str().len() + 1,
        };
        if prefix + self.base.len() > MAX_LEN {
            return Err(DocumentIdError::TooLong);
        }
        Ok(self)
    }

    fn with_variant(&self, variant: DocumentVariant) -> Self {
        Self {
            base: self.base.clone(),
            variant,
        }
    }
}

/// A validated key for looking up a document without copying its base id.
/// Published and draft keys borrow all text. Parsing a version owns only
/// its release id. Hashes exactly like the corresponding [`DocumentId`].
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct DocumentIdRef<'a> {
    base: &'a str,
    variant: Cow<'a, DocumentVariant>,
}

impl<'a> From<&'a DocumentId> for DocumentIdRef<'a> {
    fn from(id: &'a DocumentId) -> Self {
        Self {
            base: id.base(),
            variant: Cow::Borrowed(id.variant()),
        }
    }
}

impl Hash for DocumentId {
    fn hash<H: Hasher>(&self, state: &mut H) {
        DocumentIdRef::from(self).hash(state);
    }
}

impl FromStr for DocumentId {
    type Err = DocumentIdError;

    fn from_str(id: &str) -> Result<Self, Self::Err> {
        let parts = DocumentIdRef::try_from(id)?;
        Ok(Self {
            base: parts.base.to_owned(),
            variant: parts.variant.into_owned(),
        })
    }
}

impl<'a> TryFrom<&'a str> for DocumentIdRef<'a> {
    type Error = DocumentIdError;

    fn try_from(id: &'a str) -> Result<Self, Self::Error> {
        validate_text(id)?;
        let (base, variant) = if let Some(base) = id.strip_prefix(DRAFTS_PREFIX) {
            (base, DocumentVariant::Draft)
        } else if let Some(rest) = id.strip_prefix(VERSIONS_PREFIX) {
            let (release, base) = rest.split_once('.').unwrap_or((rest, ""));
            (base, DocumentVariant::Version(release.parse()?))
        } else {
            (id, DocumentVariant::Published)
        };
        if base.is_empty() {
            return Err(DocumentIdError::MissingBase);
        }
        Ok(Self {
            base,
            variant: Cow::Owned(variant),
        })
    }
}

/// The character rules of the whole id, before it is split.
fn validate_text(id: &str) -> Result<(), DocumentIdError> {
    let mut chars = id.chars();
    let first = chars.next().ok_or(DocumentIdError::Empty)?;
    if !(first.is_ascii_alphanumeric() || first == '_') {
        return Err(DocumentIdError::InvalidStart(first));
    }
    // Keep the diagnostic order (invalid character, length, empty segment)
    // while checking segment boundaries in the same O(bytes) pass.
    let mut previous_dot = false;
    let mut empty_segment = false;
    for c in chars {
        let dot = c == '.';
        if !dot && !is_segment_char(c) {
            return Err(DocumentIdError::InvalidCharacter(c));
        }
        empty_segment |= dot && previous_dot;
        previous_dot = dot;
    }
    if id.len() > MAX_LEN {
        return Err(DocumentIdError::TooLong);
    }
    if empty_segment {
        return Err(DocumentIdError::EmptySegment);
    }
    Ok(())
}

/// A variant's id prefix, written without an allocation.
struct IdPrefix<'a>(&'a DocumentVariant);

impl fmt::Display for IdPrefix<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            DocumentVariant::Published => Ok(()),
            DocumentVariant::Draft => f.write_str(DRAFTS_PREFIX),
            DocumentVariant::Version(release) => write!(f, "{VERSIONS_PREFIX}{release}."),
        }
    }
}

impl fmt::Display for DocumentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", IdPrefix(&self.variant), self.base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<DocumentId, DocumentIdError> {
        text.parse()
    }

    #[test]
    fn borrowed_keys_match_owned_keys_including_the_variant() {
        use std::hash::{BuildHasher, RandomState};
        let state = RandomState::new();
        let inputs = [
            "p",
            "drafts.p",
            "versions.first.p",
            "versions.second.p",
            "_.groups.p",
        ];
        for text in inputs {
            let owned = parse(text).unwrap();
            let key = DocumentIdRef::try_from(text).unwrap();
            assert_eq!(state.hash_one(&key), state.hash_one(&owned));
            for other in inputs {
                assert_eq!(
                    key == DocumentIdRef::from(&parse(other).unwrap()),
                    text == other
                );
            }
        }
        // A published base that itself starts with a variant prefix is distinct.
        let nested = parse("drafts.drafts.p").unwrap().published();
        assert_ne!(
            DocumentIdRef::from(&nested),
            DocumentIdRef::try_from("drafts.p").unwrap()
        );
    }

    #[test]
    fn splits_published_draft_and_version_ids() {
        let published = parse("post-1").unwrap();
        assert_eq!(
            (published.base(), published.variant()),
            ("post-1", &DocumentVariant::Published)
        );
        let draft = parse("drafts.post-1").unwrap();
        assert_eq!(
            (draft.base(), draft.variant()),
            ("post-1", &DocumentVariant::Draft)
        );
        let version = parse("versions.rA.post-1").unwrap();
        assert_eq!(version.base(), "post-1");
        assert_eq!(
            version.variant(),
            &DocumentVariant::Version("rA".parse().unwrap())
        );
    }

    #[test]
    fn base_may_contain_dots() {
        assert_eq!(parse("versions.rA.a.b").unwrap().base(), "a.b");
        assert_eq!(parse("drafts.a.b").unwrap().base(), "a.b");
        let system = parse("_.releases.rA").unwrap();
        assert_eq!(system.variant(), &DocumentVariant::Published);
        assert_eq!(
            parse("drafts").unwrap().variant(),
            &DocumentVariant::Published
        );
    }

    #[test]
    fn round_trips_and_converts_between_variants() {
        for text in ["a", "drafts.a", "versions.r1.a", "_.releases.r1"] {
            assert_eq!(parse(text).unwrap().to_string(), text);
        }
        let draft = parse("drafts.a").unwrap();
        assert_eq!(draft.published().to_string(), "a");
        assert_eq!(draft.published().draft(), draft);
        assert_eq!(
            draft.version("r2".parse().unwrap()).to_string(),
            "versions.r2.a"
        );
    }

    #[test]
    fn checked_variants_match_parsing_the_formatted_id() {
        let release: ReleaseId = "r1".parse().unwrap();
        for len in [1, 117, 118, 121, 122, 128] {
            let id = parse(&"a".repeat(len)).unwrap();
            let draft = format!("{DRAFTS_PREFIX}{}", id.base());
            assert_eq!(id.try_draft(), parse(&draft), "draft of {len}");
            let version = format!("{VERSIONS_PREFIX}{release}.{}", id.base());
            assert_eq!(id.try_version(release.clone()), parse(&version));
        }
        let draft = parse("drafts.a").unwrap();
        assert_eq!(draft.try_draft(), Ok(draft.clone()));
        assert_eq!(
            draft.try_version(release).unwrap().to_string(),
            "versions.r1.a"
        );
    }

    #[test]
    fn a_variant_prefix_and_the_base_make_its_id() {
        for text in ["a", "drafts.a", "versions.r1.a.b"] {
            let id = parse(text).unwrap();
            assert_eq!(format!("{}{}", id.variant().id_prefix(), id.base()), text);
        }
    }

    #[test]
    fn rejects_empty() {
        assert_eq!(parse(""), Err(DocumentIdError::Empty));
    }

    #[test]
    fn rejects_too_long() {
        assert!(parse(&"a".repeat(128)).is_ok());
        assert_eq!(parse(&"a".repeat(129)), Err(DocumentIdError::TooLong));
    }

    #[test]
    fn rejects_bad_start() {
        assert_eq!(parse("-a"), Err(DocumentIdError::InvalidStart('-')));
        assert_eq!(parse(".a"), Err(DocumentIdError::InvalidStart('.')));
    }

    #[test]
    fn rejects_bad_characters() {
        assert_eq!(parse("a b"), Err(DocumentIdError::InvalidCharacter(' ')));
        assert_eq!(parse("a/b"), Err(DocumentIdError::InvalidCharacter('/')));
        assert_eq!(parse("a,b"), Err(DocumentIdError::InvalidCharacter(',')));
    }

    #[test]
    fn character_errors_precede_length_and_empty_segments() {
        let over = format!("{}..p", "a".repeat(MAX_LEN));
        assert_eq!(parse(&over), Err(DocumentIdError::TooLong));
        assert_eq!(
            parse(&format!("{over}é")),
            Err(DocumentIdError::InvalidCharacter('é'))
        );
    }

    #[test]
    fn rejects_double_dots() {
        assert_eq!(parse("a..b"), Err(DocumentIdError::EmptySegment));
    }

    #[test]
    fn rejects_missing_base() {
        assert_eq!(parse("drafts."), Err(DocumentIdError::MissingBase));
        assert_eq!(parse("versions.rA"), Err(DocumentIdError::MissingBase));
        assert_eq!(parse("versions.rA."), Err(DocumentIdError::MissingBase));
    }

    #[test]
    fn rejects_invalid_release() {
        assert_eq!(
            parse("versions.drafts.a"),
            Err(DocumentIdError::InvalidRelease(ReleaseIdError::Reserved(
                "drafts".into()
            )))
        );
    }

    #[test]
    fn serde_is_the_id_string() {
        let id: DocumentId = serde_json::from_str("\"drafts.x\"").unwrap();
        assert_eq!(id.variant(), &DocumentVariant::Draft);
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"drafts.x\"");
        assert!(serde_json::from_str::<DocumentId>("\"a..b\"").is_err());
    }
}
