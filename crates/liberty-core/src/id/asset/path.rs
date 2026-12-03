//! [`CdnPath`]: the URL path of an asset on the CDN.

use std::fmt;

use super::text::FileName;
use super::{AssetFamily, AssetIdError, CdnAssetId, CdnPathFault};
use crate::{DatasetName, ProjectId};

/// The `/images/` segment that names a Canvas on Sanity's CDN, never a project.
const CANVAS_SEGMENT: &str = "canvases";

/// A parsed CDN path: `/images/<project>/<dataset>/<hash>-<w>x<h>.<ext>` or
/// `/files/<project>/<dataset>/<hash>.<ext>`, each with an optional
/// `/<vanity name>` that only names the download.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CdnPath {
    /// The project the path names.
    pub project: ProjectId,
    /// The dataset the path names.
    pub dataset: DatasetName,
    /// The asset the file name names.
    pub asset: CdnAssetId,
    /// The vanity file name: the download name only, never the asset.
    pub vanity: Option<String>,
}

impl CdnPath {
    /// Parses a URL path (no query string). Media Library and Canvas paths
    /// are not paths of a project's dataset and are refused.
    pub fn parse(path: &str) -> Result<Self, AssetIdError> {
        Self::parts(path).map_err(|fault| AssetIdError::MalformedPath {
            path: path.to_owned(),
            fault,
        })
    }

    fn parts(path: &str) -> Result<Self, CdnPathFault> {
        let mut segments = path
            .strip_prefix('/')
            .ok_or(CdnPathFault::Prefix)?
            .split('/');
        let family = match segments.next() {
            Some("images") => AssetFamily::Image,
            Some("files") => AssetFamily::File,
            _ => return Err(CdnPathFault::Prefix),
        };
        let (Some(project), Some(dataset), Some(file)) =
            (segments.next(), segments.next(), segments.next())
        else {
            return Err(CdnPathFault::Segments);
        };
        let vanity = match (segments.next(), segments.next()) {
            (None, _) => None,
            (Some(name), None) if !name.is_empty() => Some(name.to_owned()),
            _ => return Err(CdnPathFault::Segments),
        };
        if family == AssetFamily::Image && project == CANVAS_SEGMENT {
            return Err(CdnPathFault::Canvas);
        }
        let parsed: ProjectId = project.parse().map_err(CdnPathFault::Project)?;
        // `ProjectId` lowercases; a path spells it exactly once, in lowercase.
        if parsed.as_str() != project {
            return Err(CdnPathFault::ProjectCase);
        }
        Ok(Self {
            project: parsed,
            dataset: dataset.parse().map_err(CdnPathFault::Dataset)?,
            asset: CdnAssetId::from_file_name(family, file).ok_or(CdnPathFault::FileName)?,
            vanity,
        })
    }
}

impl fmt::Display for CdnPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let file = FileName(self.asset.kind, &self.asset.hash, &self.asset.extension);
        let segment = self.asset.kind.cdn_segment();
        write!(f, "/{segment}/{}/{}/{file}", self.project, self.dataset)?;
        self.vanity
            .as_ref()
            .map_or(Ok(()), |name| write!(f, "/{name}"))
    }
}
