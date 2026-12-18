//! Completing a fetched checkout: downloading the datasets the suite
//! references by URL (the suite file itself comes from the generic
//! release-asset fetcher).

use camino::Utf8Path;

use super::dataset::{cache_path, unavailable_path};
use super::entry::Suite;
use crate::fs::remove_if_present;
use crate::upstream::{download, write_file};

/// Downloads every dataset that has no inline documents into `datasets/<_id>.json`.
///
/// A dataset that cannot be downloaded is returned as a warning and marked in
/// `datasets/<_id>.unavailable`, so the run fails its tests with the cause
/// instead of running them on an empty dataset.
pub(super) fn datasets(dir: &Utf8Path) -> anyhow::Result<Vec<String>> {
    let suite = Suite::load(&dir.join(Suite::FILE))?;
    let mut warnings = Vec::new();
    for dataset in suite.datasets.values().filter(|d| d.documents.is_none()) {
        let cache = cache_path(dir, &dataset.id);
        let marker = unavailable_path(dir, &dataset.id);
        match download(&dataset.url) {
            Ok(bytes) => {
                write_file(&cache, &bytes)?;
                remove_if_present(&marker)?;
            }
            Err(error) => {
                let cause = format!("{error:#}");
                write_file(&marker, format!("{}: {cause}", dataset.url).as_bytes())?;
                remove_if_present(&cache)?;
                warnings.push(format!("dataset {} ({}): {cause}", dataset.id, dataset.url));
            }
        }
    }
    Ok(warnings)
}
