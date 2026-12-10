//! Optional reconciliation of an independent source projection with the
//! archive's content identities. Preserve drafts and versions as distinct IDs.

use std::collections::HashMap;

use liberty_core::{DocumentId, DocumentType, DocumentVariant, Rev};
use liberty_value::Value;

use super::InventoryError;
use super::index::{self, Match, State};
use crate::document::header::Header;
use crate::document::is_content;
use crate::{ArchiveReader, DocumentComparison, Result};

struct Identity {
    kind: String,
    rev: Rev,
}

/// One inline slot per distinct ID plus variable-length fields, including
/// the unbounded revision string. Hash-table slack adds a constant factor.
/// Count all keys, including unexpected IDs retained for duplicate detection.
struct Budget {
    limit: u64,
    used: u64,
}

impl Budget {
    fn reserve(&mut self, id: &DocumentId, fields: usize) -> Result<()> {
        let release_bytes = match id.variant() {
            DocumentVariant::Version(release) => release.as_str().len(),
            DocumentVariant::Published | DocumentVariant::Draft => 0,
        };
        let row =
            size_of::<(DocumentId, State<Identity>)>() + id.base().len() + release_bytes + fields;
        self.used = self.used.saturating_add(row as u64);
        if self.used > self.limit {
            return Err(InventoryError::DocumentLimit { limit: self.limit }.into());
        }
        Ok(())
    }
}

/// O(input bytes) expected total time. No document bodies survive a row.
pub(super) struct Inventory {
    ids: HashMap<DocumentId, State<Identity>>,
    budget: Budget,
    report: DocumentComparison,
}

impl Inventory {
    pub(super) async fn read(source: ArchiveReader, bytes: u64) -> Result<Self> {
        let mut inventory = Self {
            ids: HashMap::new(),
            budget: Budget {
                limit: bytes,
                used: 0,
            },
            report: DocumentComparison::default(),
        };
        index::rows(source, |raw, line| inventory.expect(raw, line)).await?;
        inventory.report.expected = inventory.ids.len() as u64;
        Ok(inventory)
    }

    fn expect(&mut self, raw: &str, line: u64) -> Result<()> {
        let Ok(Header { id, kind, rev }) = Header::content(raw) else {
            return Err(InventoryError::SourceDocument { line }.into());
        };
        self.budget.reserve(&id, kind.len() + rev.as_str().len())?;
        let expected = State::Pending(
            line,
            Identity {
                kind: kind.into_owned(),
                rev,
            },
        );
        if self.ids.insert(id, expected).is_some() {
            return Err(InventoryError::DuplicateSourceDocument { line }.into());
        }
        Ok(())
    }

    pub(super) fn document(&mut self, id: &DocumentId, doc: &Value, line: u64) -> Result<()> {
        let invalid = || InventoryError::ArchiveDocument { line };
        let kind = doc
            .get("_type")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?;
        if !is_content(id, kind) {
            return Ok(());
        }
        let rev = doc
            .get("_rev")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?;
        let Ok(rev) = rev.parse::<Rev>() else {
            return Err(invalid().into());
        };
        if DocumentType::check(kind).is_err() {
            return Err(invalid().into());
        }
        match index::observe(&mut self.ids, id, |_| self.budget.reserve(id, 0))? {
            Match::Duplicate => {
                return Err(InventoryError::DuplicateArchiveDocument { line }.into());
            }
            Match::Unexpected => self.report.unexpected.push_ref(id),
            Match::Expected(expected) => {
                let same_type = expected.kind == kind;
                let same_revision = expected.rev == rev;
                if !same_type {
                    self.report.changed_types.push_ref(id);
                }
                if !same_revision {
                    self.report.changed_revisions.push_ref(id);
                }
                if same_type && same_revision {
                    self.report.verified += 1;
                }
            }
        }
        Ok(())
    }

    pub(super) fn finish(mut self) -> DocumentComparison {
        self.report.missing = index::pending(self.ids);
        self.report
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use liberty_core::{DocumentId, ImportLimits};
    use serde_json::json;

    use super::{ArchiveReader, Inventory, InventoryError};
    use crate::{Error, report::SAMPLE};

    fn source(rows: &[String]) -> ArchiveReader {
        ArchiveReader::from_reader(
            Cursor::new(rows.join("\n").into_bytes()),
            ImportLimits::DEFAULT,
        )
    }

    fn row(id: &str, rev: &str) -> String {
        json!({"_id":id, "_type":"post", "_rev":rev}).to_string()
    }

    #[tokio::test]
    async fn budget_includes_revision_text_and_unexpected_ids() {
        let short = row("versions.one.a", "r");
        let budget = Inventory::read(source(std::slice::from_ref(&short)), 1024)
            .await
            .unwrap()
            .budget
            .used;
        let mut exact = Inventory::read(source(std::slice::from_ref(&short)), budget)
            .await
            .unwrap();
        assert!(matches!(
            Inventory::read(source(&[row("versions.one.a", "rr")]), budget).await,
            Err(Error::Inventory(InventoryError::DocumentLimit { .. }))
        ));
        exact
            .document(
                &"versions.one.a".parse().unwrap(),
                &short.parse().unwrap(),
                1,
            )
            .unwrap();
        let other = row("other", "r").parse().unwrap();
        assert!(matches!(
            exact.document(&"other".parse().unwrap(), &other, 2),
            Err(Error::Inventory(InventoryError::DocumentLimit { .. }))
        ));
    }

    #[tokio::test]
    async fn missing_sample_keeps_source_order_and_full_count() {
        let count = SAMPLE.get() + 3;
        let ids: Vec<DocumentId> = (0..count)
            .rev()
            .map(|n| format!("drafts.post{n}").parse().unwrap())
            .collect();
        let rows: Vec<_> = ids.iter().map(|id| row(&id.to_string(), "r")).collect();
        let mut index = Inventory::read(source(&rows), ImportLimits::DEFAULT.pipeline_bytes)
            .await
            .unwrap();
        index
            .document(&ids[0], &rows[0].parse().unwrap(), 1)
            .unwrap();
        let report = index.finish();
        assert_eq!(report.expected, count as u64);
        assert_eq!(report.verified, 1);
        assert_eq!(report.missing.total, (count - 1) as u64);
        assert_eq!(report.missing.first, &ids[1..=SAMPLE.get()]);
    }
}
