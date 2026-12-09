//! [`UploadRequest`]: what the client asked for, already parsed from the
//! wire, and the body it streams.

use bytes::Bytes;
use futures_util::stream::BoxStream;
use liberty_core::AssetId;
use liberty_store::AssetFieldKey;
use liberty_wire::UploadParams;

use super::provenance::{AssetProvenance, FieldSource};
use crate::error::AssetError;

/// The upload body as it arrives; the service counts it against the
/// upload limits while it streams.
pub type BodyStream = BoxStream<'static, std::io::Result<Bytes>>;

/// Which endpoint received the upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadKind {
    /// `POST /assets/images/{dataset}`.
    Image,
    /// `POST /assets/files/{dataset}`.
    File,
}

impl UploadKind {
    /// The `_type` of the asset document this endpoint creates.
    pub fn document_type(self) -> &'static str {
        match self {
            Self::Image => "sanity.imageAsset",
            Self::File => "sanity.fileAsset",
        }
    }
}

/// One upload's parameters: the endpoint, the `Content-Type` and the query
/// string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadRequest {
    /// Image or file.
    pub kind: UploadKind,
    /// The client's `Content-Type`, parsed: the `mimeType` of a file;
    /// never trusted for an image, whose type is sniffed.
    pub declared_type: Option<mime::Mime>,
    /// The query parameters (`meta` is read for images only).
    pub params: UploadParams,
    /// Import provenance from a `sanity dataset export` archive (plan M6-A1).
    /// HTTP uploads ALWAYS pass `None`.
    pub provenance: Option<AssetProvenance>,
}

impl UploadRequest {
    /// Use the same digest for the document and its staged fields. Only
    /// validated imports may read those fields, before any blob claim.
    pub(super) async fn verify_and_restore(
        &mut self,
        computed: &AssetId,
        source: impl FieldSource,
    ) -> Result<(), AssetError> {
        if let Some(provenance) = &mut self.provenance {
            provenance.verify_id(computed)?;
            let key = AssetFieldKey {
                family: computed.kind.family(),
                sha1: computed.sha1,
            };
            source.resolve(key, &mut provenance.fields).await?;
        }
        Ok(())
    }

    /// An import upload (`liberty import`): no wire parameters and no
    /// declared type; everything the document keeps comes from
    /// `provenance` (the export's id and its `assets.json` fields).
    pub fn for_import(kind: UploadKind, provenance: AssetProvenance) -> Self {
        Self {
            kind,
            declared_type: None,
            params: UploadParams::default(),
            provenance: Some(provenance),
        }
    }

    /// The filename used to determine a file upload's extension: exported
    /// `originalFilename` from provenance when present, else `params.filename`.
    pub(super) fn effective_filename(&self) -> Option<&str> {
        self.provenance
            .as_ref()
            .and_then(|provenance| provenance.fields.original_filename())
            .or(self.params.filename.as_deref())
    }
}
