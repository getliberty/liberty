//! One `data.ndjson` line made ready for the bulk writer: parsed, routed
//! by the system-document table, transformed (pointers, reference rules,
//! CDN URL count), checked against the project's datasets, and counted.
//! An unchanged document keeps its exact text. `O(line)`.

use std::collections::{HashMap, HashSet};

use liberty_core::{AssetId, DocumentId, ProjectId, RELEASE_DOCUMENT_PREFIX, ReleaseState};
use liberty_value::Value;

use super::skip::{Route, route};
use super::transform::{RemoteAssets, TransformOptions, TransformReport, transform_with};
use crate::options::{CrossDatasetReferences, ImportOptions};
use crate::tally::Tally;
use crate::{Error, Result, SystemDocumentTotals, SystemDocuments};

/// One document ready for the writer.
#[derive(Debug)]
pub(crate) struct Prepared {
    /// Its NDJSON line (newline included).
    pub(crate) line: Vec<u8>,
    /// The asset ids its restored references name.
    pub(crate) asset_refs: Vec<AssetId>,
}

/// What the document stage needs to prepare a line.
#[derive(Debug)]
pub(crate) struct DocumentStage<'a> {
    pub(crate) options: &'a ImportOptions,
    /// The target project (`_projectId` of kept cross-dataset references).
    pub(crate) project: &'a ProjectId,
    /// The project's dataset names: a kept cross-dataset reference must
    /// name one (`IMP/validateCdrDatasets.ts`).
    pub(crate) datasets: HashSet<String>,
    /// Export id → id of the bytes (`--rehash-mismatched-assets`).
    pub(crate) rehashed: Option<&'a HashMap<AssetId, AssetId>>,
}

impl DocumentStage<'_> {
    /// The line to write for document `line` with the asset ids it points
    /// at, or `None` when it is skipped.
    pub(crate) fn prepare(
        &self,
        line: u64,
        raw: String,
        tally: &mut Tally,
    ) -> Result<Option<Prepared>> {
        tally.report.documents.read += 1;
        let Analysis::Content { id, doc, summary } =
            self.inspect(line, &raw, &mut tally.report.system_documents)?
        else {
            return Ok(None);
        };
        let unchanged = !summary.changed();
        tally.document(&id, &summary);
        let mut bytes = if unchanged {
            raw.into_bytes()
        } else {
            doc.to_json_string().into_bytes()
        };
        bytes.push(b'\n');
        Ok(Some(Prepared {
            line: bytes,
            asset_refs: summary.restored_assets,
        }))
    }

    /// Native checks shared by the first rehash pass and the writer.
    /// No serialization, job progress or upload depends on a partial line.
    pub(crate) fn inspect(
        &self,
        line: u64,
        raw: &str,
        system: &mut SystemDocumentTotals,
    ) -> Result<Analysis> {
        let analysis = analyze(
            line,
            raw,
            self.options.system_documents,
            &self.transform(),
            system,
            &mut RemoteAssets::Refuse,
            |_, _| Ok(()),
        )?;
        if let Analysis::Content { id, summary, .. } = &analysis {
            self.check_cross_datasets(summary)
                .map_err(|source| at_document(line, id, source))?;
        }
        Ok(analysis)
    }

    fn transform(&self) -> TransformOptions<'_> {
        TransformOptions {
            target_project_id: Some(self.project),
            skip_cross_dataset_references: self.options.cross_dataset_references
                == CrossDatasetReferences::Skip,
            literal_cdn_hosts: self.options.literal_cdn_hosts,
            rehashed_assets: self.rehashed,
        }
    }

    /// Refuses a kept cross-dataset reference to a dataset the project
    /// lacks, as the CLI does before writing (`IMP/validateCdrDatasets.ts`).
    fn check_cross_datasets(&self, summary: &TransformReport) -> Result<()> {
        match summary
            .cross_datasets
            .iter()
            .find(|name| !self.datasets.contains(name.as_str()))
        {
            Some(missing) => Err(Error::CrossDatasetTargetMissing {
                dataset: missing.clone(),
                project: self.project.clone(),
            }),
            None => Ok(()),
        }
    }
}

/// Only content can reach the bulk writer. The offline check can additionally
/// plan one definition at a time without parsing the document again.
pub(crate) enum Analysis {
    Content {
        id: DocumentId,
        doc: Value,
        summary: TransformReport,
    },
    Definition {
        id: DocumentId,
        doc: Value,
    },
    Skipped,
}

/// Shared by the preflight and the writer. Count skipped system documents
/// before transforming content so both commands inspect exactly the same lines.
/// Observe the original identity before reference cleanup can add a type.
pub(crate) fn analyze(
    line: u64,
    raw: &str,
    policy: SystemDocuments,
    options: &TransformOptions<'_>,
    system: &mut SystemDocumentTotals,
    remote: &mut RemoteAssets,
    inspect: impl FnOnce(&DocumentId, &Value) -> Result<()>,
) -> Result<Analysis> {
    let value: Value =
        raw.parse()
            .map_err(|error: liberty_value::Error| Error::InvalidDocument {
                line,
                message: error.to_string(),
            })?;
    let id_text = id_text(line, &value)?;
    let id = parse_id(line, id_text)?;
    match route(id_text, policy) {
        Route::Content => {}
        Route::Skip(prefix) => {
            system.skip(prefix);
            return Ok(Analysis::Skipped);
        }
        Route::Definition => {
            // The general sample can fill long before a scheduled release.
            // Clone only the IDs the separate sample actually retains.
            if id_text.starts_with(RELEASE_DOCUMENT_PREFIX)
                && value.get("state").and_then(Value::as_str)
                    == Some(ReleaseState::Scheduled.as_str())
            {
                system.scheduled_releases.push_ref(&id);
            }
            system.definitions_not_imported.push_ref(&id);
            return Ok(Analysis::Definition { id, doc: value });
        }
    }
    if liberty_store::is_system_group_id(id_text) {
        system.projected.push_ref(&id);
    } else {
        inspect(&id, &value)?;
    }
    let (doc, summary) =
        transform_with(value, options, remote).map_err(|source| at_document(line, &id, source))?;
    Ok(Analysis::Content { id, doc, summary })
}

fn at_document(line: u64, id: &DocumentId, source: Error) -> Error {
    Error::Document {
        line,
        id: id.to_string(),
        source: Box::new(source),
    }
}

/// The document's `_id`, which the bulk writer needs (the CLI generates a
/// missing one; an export always has it).
fn id_text(line: u64, value: &Value) -> Result<&str> {
    value
        .get("_id")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::InvalidDocument {
            line,
            message: "a document needs a string `_id`".to_owned(),
        })
}

/// `text` as a document id.
fn parse_id(line: u64, text: &str) -> Result<DocumentId> {
    text.parse().map_err(|error| Error::InvalidDocument {
        line,
        message: format!("invalid `_id` {text:?}: {error}"),
    })
}
