//! The query parameters of `POST /assets/{images,files}/{dataset}`: [`UploadParams`].
//!
//! Parameters the endpoint does not name are ignored: the reference's
//! answer to them is not recorded, and refusing them could break client
//! code that works against it (decision `2026-12-04-m4-a9-upload-service`).

use std::fmt;

use liberty_core::MetaField;

use crate::data::param::ParamError;
use crate::data::param::scalar::{choice, once};

/// The `meta` spellings: core's [`MetaField::NAMED`], in its order, then
/// `none`.
const META_CHOICES: [&str; MetaField::NAMED.len() + 1] = {
    let mut choices = ["none"; MetaField::NAMED.len() + 1];
    let mut index = 0;
    while index < MetaField::NAMED.len() {
        choices[index] = MetaField::NAMED[index].0;
        index += 1;
    }
    choices
};

/// Which metadata an image upload asks for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum MetaSelection {
    /// No `meta` parameter: the server's default set.
    #[default]
    Default,
    /// Exactly these, in request order (`meta=none` lists nothing and
    /// adds nothing to the others).
    Listed(Vec<MetaField>),
}

/// Where an asset came from: the asset document's `source`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetSource {
    /// `sourceId`.
    pub id: String,
    /// `sourceName`.
    pub name: Option<String>,
    /// `sourceUrl`.
    pub url: Option<String>,
}

/// The parsed query parameters of an upload.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UploadParams {
    /// `meta` (read for images only).
    pub meta: MetaSelection,
    /// `filename`: the document's `originalFilename`.
    pub filename: Option<String>,
    /// `label`.
    pub label: Option<String>,
    /// `title`.
    pub title: Option<String>,
    /// `description`.
    pub description: Option<String>,
    /// `creditLine`.
    pub credit_line: Option<String>,
    /// `sourceId`, `sourceName`, `sourceUrl`.
    pub source: Option<AssetSource>,
    /// `tag`: request tagging only, never stored.
    pub tag: Option<String>,
}

/// Why upload parameters are refused (400).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadParamError {
    /// A value is refused: an unknown `meta` value, a repeated parameter.
    Param(ParamError),
    /// `sourceName` or `sourceUrl` without `sourceId`.
    SourceWithoutId,
}

impl fmt::Display for UploadParamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Param(error) => error.fmt(f),
            Self::SourceWithoutId => f.write_str("sourceName and sourceUrl require sourceId"),
        }
    }
}

impl std::error::Error for UploadParamError {}

impl From<ParamError> for UploadParamError {
    fn from(error: ParamError) -> Self {
        Self::Param(error)
    }
}

impl UploadParams {
    /// Parses the URL query string's `(name, value)` pairs, in order.
    /// O(pairs).
    pub fn parse(pairs: &[(String, String)]) -> Result<Self, UploadParamError> {
        let mut parsed = Self::default();
        let mut meta: Option<Vec<MetaField>> = None;
        let (mut source_id, mut source_name, mut source_url) = (None, None, None);
        for (name, value) in pairs {
            let value = value.clone();
            match name.as_str() {
                "meta" => {
                    let listed = meta.get_or_insert_with(Vec::new);
                    let index = choice("meta", &value, &META_CHOICES)?;
                    // `none` is the last choice and names no field.
                    if let Some((_, field)) = MetaField::NAMED.get(index) {
                        listed.push(*field);
                    }
                }
                "filename" => once(&mut parsed.filename, "filename", value)?,
                "label" => once(&mut parsed.label, "label", value)?,
                "title" => once(&mut parsed.title, "title", value)?,
                "description" => once(&mut parsed.description, "description", value)?,
                "creditLine" => once(&mut parsed.credit_line, "creditLine", value)?,
                "sourceId" => once(&mut source_id, "sourceId", value)?,
                "sourceName" => once(&mut source_name, "sourceName", value)?,
                "sourceUrl" => once(&mut source_url, "sourceUrl", value)?,
                "tag" => once(&mut parsed.tag, "tag", value)?,
                _ => {}
            }
        }
        parsed.meta = meta.map_or(MetaSelection::Default, MetaSelection::Listed);
        parsed.source = match source_id {
            Some(id) => Some(AssetSource {
                id,
                name: source_name,
                url: source_url,
            }),
            None if source_name.is_some() || source_url.is_some() => {
                return Err(UploadParamError::SourceWithoutId);
            }
            None => None,
        };
        Ok(parsed)
    }
}
