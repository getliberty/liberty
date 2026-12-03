//! The query perspective: which document variants a read sees, and how
//! drafts and release versions overlay published documents.
//!
//! Wire form (the `perspective` query parameter):
//! `raw`, `published`, `drafts`, `previewDrafts` (deprecated alias of
//! `drafts`), or a comma-separated stack such as `rA,rB,drafts` where
//! earlier layers win and published documents are the implicit bottom
//! layer.
//!
//! Canonical form: `Display` writes keywords as `raw`, `published`,
//! `drafts` (never `previewDrafts`) and a stack as its layers joined by `,`
//! in precedence order. A stack is never a lone keyword: a one-layer
//! `drafts` or `published` is that keyword's perspective. So `Display`
//! then `FromStr` is the identity on every [`Perspective`].

use std::fmt;
use std::str::FromStr;

use serde_with::{DeserializeFromStr, SerializeDisplay};

use crate::api_version::ApiVersion;
use crate::id::{ReleaseId, ReleaseIdError};
use crate::policy::Policy;

/// The most layers a stack may have.
const MAX_LAYERS: usize = 200;

/// Which documents a read sees.
#[derive(Debug, Clone, PartialEq, Eq, Hash, SerializeDisplay, DeserializeFromStr)]
pub enum Perspective {
    /// Every document, ids unchanged (`drafts.x`, `versions.r.x`, `x`).
    Raw,
    /// Only published documents.
    Published,
    /// Drafts overlay published documents; results carry the published
    /// `_id` and the original id in `_originalId`.
    Drafts,
    /// A release stack (`rA,rB,drafts[,published]`): the layers overlay
    /// published documents in order, first layer wins.
    Stack(PerspectiveStack),
}

/// The layers of a [`Perspective::Stack`]: 1 to 200, never a lone
/// `drafts` or `published` (those are [`Perspective::Drafts`] and
/// [`Perspective::Published`]). Built only through [`Perspective::stack`]
/// or parsing.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PerspectiveStack(Vec<PerspectiveLayer>);

/// One layer of a [`PerspectiveStack`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PerspectiveLayer {
    /// The versions in a release.
    Release(ReleaseId),
    /// The drafts.
    Drafts,
    /// The published documents (always the implicit bottom layer).
    Published,
}

/// Why a `perspective` value is invalid.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PerspectiveError {
    /// The value or one of its comma-separated layers is empty.
    #[error("perspective must not be empty or contain empty layers")]
    EmptyLayer,
    /// `raw` appears in a stack of more than one layer.
    #[error("the raw perspective cannot be combined with other perspectives")]
    RawInStack,
    /// More than 200 layers.
    #[error("a perspective stack may have at most {MAX_LAYERS} layers")]
    TooManyLayers,
    /// A layer is neither a keyword nor a valid release id.
    #[error("invalid release in perspective: {0}")]
    InvalidRelease(#[from] ReleaseIdError),
}

impl Perspective {
    /// The perspective a query gets when it names none: `published` where
    /// [`Policy::PublishedPerspectiveDefault`] applies, `raw` before it.
    pub fn default_for(version: ApiVersion) -> Self {
        if Policy::PublishedPerspectiveDefault.applies(version) {
            Self::Published
        } else {
            Self::Raw
        }
    }

    /// The perspective of `layers` in precedence order: a stack, or the
    /// keyword perspective when the only layer is `drafts` or `published`.
    pub fn stack(layers: Vec<PerspectiveLayer>) -> Result<Self, PerspectiveError> {
        match layers.as_slice() {
            [] => Err(PerspectiveError::EmptyLayer),
            [PerspectiveLayer::Drafts] => Ok(Self::Drafts),
            [PerspectiveLayer::Published] => Ok(Self::Published),
            _ if layers.len() > MAX_LAYERS => Err(PerspectiveError::TooManyLayers),
            _ => Ok(Self::Stack(PerspectiveStack(layers))),
        }
    }
}

impl PerspectiveStack {
    /// The layers, first (winning) layer first.
    pub fn layers(&self) -> &[PerspectiveLayer] {
        &self.0
    }
}

impl FromStr for Perspective {
    type Err = PerspectiveError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "raw" => return Ok(Self::Raw),
            "published" => return Ok(Self::Published),
            "drafts" | "previewDrafts" => return Ok(Self::Drafts),
            _ => {}
        }
        let layers = text
            .split(',')
            .map(|layer| match layer {
                "" => Err(PerspectiveError::EmptyLayer),
                "raw" => Err(PerspectiveError::RawInStack),
                "drafts" => Ok(PerspectiveLayer::Drafts),
                "published" => Ok(PerspectiveLayer::Published),
                release => Ok(PerspectiveLayer::Release(release.parse()?)),
            })
            .collect::<Result<Vec<_>, _>>()?;
        Self::stack(layers)
    }
}

impl fmt::Display for PerspectiveLayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Release(release) => f.write_str(release.as_str()),
            Self::Drafts => f.write_str("drafts"),
            Self::Published => f.write_str("published"),
        }
    }
}

impl fmt::Display for PerspectiveStack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, layer) in self.0.iter().enumerate() {
            if index > 0 {
                f.write_str(",")?;
            }
            write!(f, "{layer}")?;
        }
        Ok(())
    }
}

impl fmt::Display for Perspective {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Raw => f.write_str("raw"),
            Self::Published => f.write_str("published"),
            Self::Drafts => f.write_str("drafts"),
            Self::Stack(stack) => write!(f, "{stack}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Perspective, PerspectiveError> {
        text.parse()
    }

    fn release(id: &str) -> PerspectiveLayer {
        PerspectiveLayer::Release(id.parse().unwrap())
    }

    fn layers(perspective: &Perspective) -> &[PerspectiveLayer] {
        match perspective {
            Perspective::Stack(stack) => stack.layers(),
            _ => &[],
        }
    }

    #[test]
    fn parses_keywords() {
        assert_eq!(parse("raw"), Ok(Perspective::Raw));
        assert_eq!(parse("published"), Ok(Perspective::Published));
        assert_eq!(parse("drafts"), Ok(Perspective::Drafts));
        assert_eq!(parse("previewDrafts"), Ok(Perspective::Drafts));
    }

    #[test]
    fn parses_stacks_in_order() {
        let stack = parse("rA,rB,drafts").unwrap();
        assert_eq!(
            layers(&stack),
            [release("rA"), release("rB"), PerspectiveLayer::Drafts]
        );
        assert_eq!(layers(&parse("rA").unwrap()), [release("rA")]);
        assert_eq!(
            layers(&parse("drafts,published").unwrap()),
            [PerspectiveLayer::Drafts, PerspectiveLayer::Published]
        );
    }

    #[test]
    fn round_trips_every_documented_form() {
        for text in [
            "raw",
            "published",
            "drafts",
            "rA,rB,drafts",
            "rA,rB,drafts,published",
            "rA,published",
            "drafts,published",
            "rA",
        ] {
            assert_eq!(parse(text).unwrap().to_string(), text);
        }
        assert_eq!(parse("previewDrafts").unwrap().to_string(), "drafts");
    }

    #[test]
    fn a_lone_keyword_layer_is_the_keyword_perspective() {
        assert_eq!(
            Perspective::stack(vec![PerspectiveLayer::Drafts]),
            Ok(Perspective::Drafts)
        );
        assert_eq!(
            Perspective::stack(vec![PerspectiveLayer::Published]),
            Ok(Perspective::Published)
        );
        let stack = Perspective::stack(vec![release("rA")]).unwrap();
        assert_eq!(parse(&stack.to_string()), Ok(stack));
    }

    #[test]
    fn rejects_empty_layers() {
        assert_eq!(parse(""), Err(PerspectiveError::EmptyLayer));
        assert_eq!(parse("rA,,drafts"), Err(PerspectiveError::EmptyLayer));
        assert_eq!(parse("rA,"), Err(PerspectiveError::EmptyLayer));
        assert_eq!(
            Perspective::stack(vec![]),
            Err(PerspectiveError::EmptyLayer)
        );
    }

    #[test]
    fn rejects_raw_in_a_stack() {
        assert_eq!(parse("raw,drafts"), Err(PerspectiveError::RawInStack));
        assert_eq!(parse("rA,raw"), Err(PerspectiveError::RawInStack));
    }

    #[test]
    fn rejects_too_many_layers() {
        let layers = |n: usize| {
            (0..n)
                .map(|i| format!("r{i}"))
                .collect::<Vec<_>>()
                .join(",")
        };
        assert!(parse(&layers(200)).is_ok());
        assert_eq!(parse(&layers(201)), Err(PerspectiveError::TooManyLayers));
    }

    #[test]
    fn rejects_invalid_releases() {
        assert!(matches!(
            parse("r.A"),
            Err(PerspectiveError::InvalidRelease(_))
        ));
    }

    #[test]
    fn default_switches_to_published_in_2025_02_19() {
        let version = |text: &str| text.parse::<ApiVersion>().unwrap();
        assert_eq!(Perspective::default_for(version("v1")), Perspective::Raw);
        assert_eq!(
            Perspective::default_for(version("v2025-02-18")),
            Perspective::Raw
        );
        assert_eq!(
            Perspective::default_for(version("v2025-02-19")),
            Perspective::Published
        );
        assert_eq!(
            Perspective::default_for(version("vX")),
            Perspective::Published
        );
    }
}
