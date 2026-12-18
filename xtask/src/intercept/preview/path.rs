//! Request path parsing and component-by-component symlink confinement for the
//! Presentation preview iframe static server.

use std::{
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};

use camino::Utf8Path;
use hyper::StatusCode;
use percent_encoding::percent_decode_str;

/// A validated relative request path under the preview root.
pub(super) struct RequestPath {
    pub(super) relative: PathBuf,
    pub(super) under_assets: bool,
}

/// The resolved outcome of looking up a [`RequestPath`] inside the preview root.
pub(super) enum Target {
    File { path: PathBuf, len: u64 },
    Rejected(StatusCode, String),
}

/// Canonicalizes `root` and verifies it is a directory.
pub(super) async fn resolve_root(root: &Utf8Path) -> Result<PathBuf, (StatusCode, String)> {
    let canonical = tokio::fs::canonicalize(root).await.map_err(|error| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            format!("preview iframe build missing at {root} ({error}); run `cargo xtask setup`"),
        )
    })?;
    match tokio::fs::metadata(&canonical).await {
        Ok(meta) if meta.is_dir() => Ok(canonical),
        Ok(_) => Err((
            StatusCode::SERVICE_UNAVAILABLE,
            format!("preview iframe root {root} is not a directory; run `cargo xtask setup`"),
        )),
        Err(error) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("reading preview root metadata at {root}: {error}"),
        )),
    }
}

/// Single-pass percent-decodes `raw` (an invalid escape stays as it is) and
/// extracts a normal relative path.
pub(super) fn parse_request_path(raw: &str) -> Result<RequestPath, String> {
    let decoded = percent_decode_str(raw)
        .decode_utf8()
        .map_err(|error| format!("request path is not valid UTF-8: {error}"))?;
    if decoded.contains('\0') || decoded.contains('\\') {
        return Err("invalid character in request path".to_owned());
    }
    let Some(stripped) = decoded.strip_prefix('/') else {
        return Err("request path must start with '/'".to_owned());
    };
    let mut relative = PathBuf::new();
    let mut under_assets = false;
    let mut first = true;
    for segment in stripped.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return Err("path traversal is not allowed".to_owned());
        }
        if first {
            under_assets = segment == "assets";
            first = false;
        }
        relative.push(segment);
    }
    if !relative
        .components()
        .all(|component| matches!(component, Component::Normal(_)))
    {
        return Err("path contains non-normal components".to_owned());
    }
    Ok(RequestPath {
        relative,
        under_assets,
    })
}

/// Walks `req.relative` component-by-component from `canonical_root`, checking
/// every symlink prefix for confinement before descending further.
pub(super) async fn resolve_target(canonical_root: &Path, req: &RequestPath) -> Target {
    if req.relative.as_os_str().is_empty() {
        return resolve_index(canonical_root).await;
    }
    let mut current = canonical_root.to_path_buf();
    for component in req.relative.components() {
        current.push(component);
        match tokio::fs::symlink_metadata(&current).await {
            Ok(meta) if meta.file_type().is_symlink() => {
                match resolve_symlink(canonical_root, &current).await {
                    Ok(resolved) => current = resolved,
                    Err(rejected) => return rejected,
                }
            }
            Ok(_) => {}
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                return resolve_missing(canonical_root, req).await;
            }
            Err(error) => {
                return Target::Rejected(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("inspecting preview path: {error}"),
                );
            }
        }
    }
    resolve_leaf(canonical_root, &current, req.under_assets).await
}

async fn resolve_symlink(canonical_root: &Path, link: &Path) -> Result<PathBuf, Target> {
    match tokio::fs::canonicalize(link).await {
        Ok(resolved) if resolved.starts_with(canonical_root) => Ok(resolved),
        Ok(_) => Err(Target::Rejected(
            StatusCode::FORBIDDEN,
            "requested path escapes preview root".to_owned(),
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => Err(Target::Rejected(
            StatusCode::FORBIDDEN,
            "requested symlink cannot be resolved inside preview root".to_owned(),
        )),
        Err(error) => Err(Target::Rejected(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("resolving preview symlink: {error}"),
        )),
    }
}

async fn resolve_leaf(canonical_root: &Path, leaf: &Path, under_assets: bool) -> Target {
    match tokio::fs::metadata(leaf).await {
        Ok(meta) if meta.is_file() => Target::File {
            path: leaf.to_path_buf(),
            len: meta.len(),
        },
        Ok(meta) if meta.is_dir() && !under_assets => resolve_index(canonical_root).await,
        Ok(_) => Target::Rejected(StatusCode::NOT_FOUND, "not found".to_owned()),
        Err(error) => Target::Rejected(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("reading metadata for preview file: {error}"),
        ),
    }
}

async fn resolve_missing(canonical_root: &Path, req: &RequestPath) -> Target {
    if req.under_assets {
        return Target::Rejected(
            StatusCode::NOT_FOUND,
            format!("asset not found: /{}", req.relative.display()),
        );
    }
    resolve_index(canonical_root).await
}

async fn resolve_index(canonical_root: &Path) -> Target {
    let index = canonical_root.join("index.html");
    match tokio::fs::canonicalize(&index).await {
        Ok(resolved) if !resolved.starts_with(canonical_root) => Target::Rejected(
            StatusCode::FORBIDDEN,
            "index.html escapes preview root".to_owned(),
        ),
        Ok(resolved) => match tokio::fs::metadata(&resolved).await {
            Ok(meta) if meta.is_file() => Target::File {
                path: resolved,
                len: meta.len(),
            },
            Ok(_) => Target::Rejected(
                StatusCode::SERVICE_UNAVAILABLE,
                format!(
                    "preview iframe index.html is not a file at {}; run `cargo xtask setup`",
                    index.display()
                ),
            ),
            Err(error) => Target::Rejected(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("reading preview index.html metadata: {error}"),
            ),
        },
        Err(error) if error.kind() == ErrorKind::NotFound => Target::Rejected(
            StatusCode::SERVICE_UNAVAILABLE,
            format!(
                "preview iframe build missing {}; run `cargo xtask setup`",
                index.display()
            ),
        ),
        Err(error) => Target::Rejected(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("resolving preview index.html: {error}"),
        ),
    }
}
