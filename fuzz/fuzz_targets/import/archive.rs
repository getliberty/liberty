//! Untrusted export archives (tar, tar.gz, bare NDJSON, assets.json, and
//! `_sanityAsset` document transforms) never panic and always terminate in
//! bounded memory under tight `ImportLimits`.
//!
//! Run: `cargo fuzz run import_archive -- -timeout=5`.
#![no_main]

use std::io::Cursor;
use std::ops::ControlFlow;

use liberty_assets::ExportedAssetFields;
use liberty_core::{AssetId, ImportLimits, Limits, ProjectId};
use liberty_import::{
    ArchiveSink, Result, TransformOptions, read_archive_sync, transform_document,
};
use liberty_store::AssetFieldKey;
use liberty_value::Value;

/// Tight caps for fuzzing so libFuzzer stays fast and bounded in memory.
const FUZZ_LIMITS: ImportLimits = ImportLimits {
    max_document_bytes: 64 * 1024,
    max_entry_bytes: 256 * 1024,
    max_gzip_ratio: 50,
    ..Limits::DEFAULT.import
};

/// Upper bound on total documents/assets drained per fuzz input.
const MAX_FUZZ_ITEMS: usize = 256;

struct FuzzSink {
    items: usize,
    project: ProjectId,
}

impl FuzzSink {
    fn step(&mut self) -> ControlFlow<()> {
        self.items = self.items.saturating_add(1);
        if self.items >= MAX_FUZZ_ITEMS {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }
}

impl ArchiveSink for FuzzSink {
    fn on_document(&mut self, _line: u64, _offset: u64, raw: String) -> Result<ControlFlow<()>> {
        if let Ok(doc) = Value::from_slice(raw.as_bytes()) {
            for skip_cdr in [false, true] {
                let opts = TransformOptions {
                    target_project_id: Some(&self.project),
                    skip_cross_dataset_references: skip_cdr,
                    literal_cdn_hosts: &["cdn.example.test"],
                    rehashed_assets: None,
                };
                if let Ok((transformed, report)) = transform_document(doc.clone(), &opts) {
                    drop((transformed, report));
                }
            }
        }
        Ok(self.step())
    }

    fn on_asset_fields(
        &mut self,
        _key: AssetFieldKey,
        fields: ExportedAssetFields,
        _bytes: u64,
    ) -> Result<ControlFlow<()>> {
        drop(fields.into_object());
        Ok(self.step())
    }

    fn on_asset_start(
        &mut self,
        _id: AssetId,
        _name: String,
        _declared_size: u64,
    ) -> Result<ControlFlow<()>> {
        Ok(self.step())
    }

    fn on_asset_chunk(&mut self, _chunk: &[u8]) -> Result<ControlFlow<()>> {
        Ok(ControlFlow::Continue(()))
    }

    fn on_asset_end(&mut self) -> Result<ControlFlow<()>> {
        Ok(ControlFlow::Continue(()))
    }
}

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    let Ok(project) = "fuzzproj".parse::<ProjectId>() else {
        return;
    };
    let mut sink = FuzzSink { items: 0, project };
    if let Err(err) = read_archive_sync(Cursor::new(data), FUZZ_LIMITS, &mut sink) {
        drop(err.to_string());
    }
});
