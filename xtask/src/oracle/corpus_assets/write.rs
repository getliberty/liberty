//! [`write`]: the generated files written into the corpus directory.

use std::io::Write as _;

use anyhow::Context as _;
use camino::Utf8Path;

use super::{DOCUMENTS, FILES};
use crate::oracle::probes::CORPUS_DIR as DIR;

/// Writes every generated file below `root`/[`DIR`], each file replaced
/// whole; prints each path.
pub(crate) fn write(root: &Utf8Path) -> anyhow::Result<()> {
    let dir = root.join(DIR);
    for (file, generate) in FILES.iter().chain(&DOCUMENTS) {
        let path = dir.join(file);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).with_context(|| format!("creating {parent}"))?;
        }
        crate::fs::replace_file(&path, &generate()?)?;
        writeln!(std::io::stdout().lock(), "wrote {DIR}/{file}")?;
    }
    Ok(())
}
