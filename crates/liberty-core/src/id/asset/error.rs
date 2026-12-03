//! Why an asset id, digest or CDN path is not valid.

use super::text::{MAX_EXTENSION_LEN, MAX_HASH_LEN};
use crate::{DatasetNameError, ProjectIdError};

/// Why an asset id, digest or CDN path is not valid.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AssetIdError {
    /// Not `image-<hash>-<width>x<height>-<ext>` or `file-<hash>-<ext>`.
    #[error(
        "malformed asset id `{0}`: expected `image-<hash>-<width>x<height>-<ext>` or `file-<hash>-<ext>`"
    )]
    Malformed(String),
    /// A well-formed id whose hash is not a SHA-1.
    #[error("asset id `{0}` does not hold a SHA-1: expected 40 lowercase hex digits")]
    NotSha1(String),
    /// A file id where an image id is needed.
    #[error("asset id `{0}` names a file: expected `image-<hash>-<width>x<height>-<ext>`")]
    NotImage(String),
    /// A digest that is not lowercase hex of its length.
    #[error("`{input}` is not a digest: expected {digits} lowercase hex digits")]
    NotHexDigest {
        /// The rejected text.
        input: String,
        /// How many hex digits the digest has.
        digits: usize,
    },
    /// A hash outside `[A-Za-z0-9_]{1,64}`.
    #[error("invalid asset hash `{0}`: expected 1 to {MAX_HASH_LEN} of `A-Z a-z 0-9 _`")]
    InvalidHash(String),
    /// An extension outside `[a-z0-9]{1,32}`.
    #[error("invalid file extension `{0}`: expected 1 to {MAX_EXTENSION_LEN} of `a-z 0-9`")]
    InvalidExtension(String),
    /// Not a CDN path of an image or file of a project's dataset.
    #[error(
        "malformed CDN path `{path}`: {fault}; expected `/images/<projectId>/<dataset>/<hash>-<width>x<height>.<ext>[/<name>]` or `/files/<projectId>/<dataset>/<hash>.<ext>[/<name>]`"
    )]
    MalformedPath {
        /// The rejected path.
        path: String,
        /// What is wrong with it.
        #[source]
        fault: CdnPathFault,
    },
}

/// What is wrong with a CDN path ([`AssetIdError::MalformedPath`]).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CdnPathFault {
    /// It does not start with `/images/` or `/files/`.
    #[error("it does not start with `/images/` or `/files/`")]
    Prefix,
    /// Too few or too many segments, or an empty vanity name.
    #[error("it does not have 3 segments after the prefix, plus an optional non-empty name")]
    Segments,
    /// The project segment is not a project id.
    #[error("invalid project id: {0}")]
    Project(#[source] ProjectIdError),
    /// The project segment is not written in lowercase.
    #[error("the project id is not lowercase")]
    ProjectCase,
    /// `/images/canvases/…`: Sanity's CDN reads it as a Canvas, not a project.
    #[error("`canvases` names a Canvas, not a project")]
    Canvas,
    /// The dataset segment is not a dataset name.
    #[error("invalid dataset name: {0}")]
    Dataset(#[source] DatasetNameError),
    /// The file name is not `<hash>-<w>x<h>.<ext>` (images) or `<hash>.<ext>` (files).
    #[error("the file name does not match the path's kind")]
    FileName,
}
