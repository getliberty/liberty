//! Strongly typed Comments v2 emoji reaction shortNames.

use std::str::FromStr;

use super::error::CommentError;

/// The six emoji shortNames permitted by Sanity's Comments v2 API.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    strum::Display,
    strum::IntoStaticStr,
    strum::VariantArray,
)]
pub enum ReactionShortName {
    /// `:-1:`
    #[strum(serialize = ":-1:")]
    ThumbsDown,
    /// `:+1:`
    #[strum(serialize = ":+1:")]
    ThumbsUp,
    /// `:eyes:`
    #[strum(serialize = ":eyes:")]
    Eyes,
    /// `:heart:`
    #[strum(serialize = ":heart:")]
    Heart,
    /// `:heavy_plus_sign:`
    #[strum(serialize = ":heavy_plus_sign:")]
    HeavyPlusSign,
    /// `:rocket:`
    #[strum(serialize = ":rocket:")]
    Rocket,
}

impl ReactionShortName {
    /// Wire and stored shortName string.
    pub fn as_str(self) -> &'static str {
        self.into()
    }

    /// Deterministic reaction `_key` matching Studio v7's optimistic toggle
    /// (`reactOperation.ts:17`: `` `${userId}-${shortName}` ``).
    pub fn reaction_key(self, user_id: &str) -> String {
        format!("{user_id}-{}", self.as_str())
    }
}

impl FromStr for ReactionShortName {
    type Err = CommentError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        <Self as strum::VariantArray>::VARIANTS
            .iter()
            .copied()
            .find(|name| name.as_str() == text)
            .ok_or_else(|| CommentError::InvalidReactionShortName(text.to_owned()))
    }
}
