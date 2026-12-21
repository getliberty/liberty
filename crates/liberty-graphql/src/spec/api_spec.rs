//! [`ApiSpec`]: a deploy specification parsed once and kept exactly as
//! sent.

use std::sync::Arc;

use liberty_core::GraphqlLimits;

use super::model::SpecModel;
use super::revision::SchemaRevision;
use crate::error::SpecError;

/// A parsed gen3 deploy specification. The text is kept byte for byte as
/// sent (what is stored and listed); the model is what the schema is built
/// from.
#[derive(Debug)]
pub struct ApiSpec {
    text: Arc<str>,
    revision: SchemaRevision,
    pub(crate) model: SpecModel,
}

impl ApiSpec {
    /// The only generation Liberty deploys and serves (plan Q19).
    pub const GENERATION: &str = "gen3";

    /// Parses `text`, refusing a specification over
    /// `limits.max_spec_bytes`, one that is not a
    /// `GeneratedApiSpecification`, or one of another generation than gen3.
    pub fn parse(text: &str, limits: &GraphqlLimits) -> Result<Self, SpecError> {
        if text.len() > limits.max_spec_bytes {
            return Err(SpecError::TooLarge {
                bytes: text.len(),
                max: limits.max_spec_bytes,
            });
        }
        let model: SpecModel = serde_json::from_str(text).map_err(|e| SpecError::Malformed {
            line: e.line(),
            column: e.column(),
            problem: e.to_string(),
        })?;
        if model.generation != Self::GENERATION {
            return Err(SpecError::Generation {
                found: model.generation,
            });
        }
        Ok(Self {
            text: text.into(),
            revision: SchemaRevision::of(text),
            model,
        })
    }

    /// The specification exactly as sent.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The revision of [`text`](Self::text).
    pub fn revision(&self) -> SchemaRevision {
        self.revision
    }
}
