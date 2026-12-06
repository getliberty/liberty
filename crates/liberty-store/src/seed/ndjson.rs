//! NDJSON seed files (Sanity's export format): one document per line,
//! read lazily so a caller can batch without holding the whole file.
//! Blank lines are skipped; each line must be valid JSON (what the import
//! then validates as a document). One allocation per line, `O(line)`.
//! Tracks the exact raw bytes read (including line endings and blank lines)
//! so [`NdjsonDocuments`] implements [`ResumableSource`].

use std::io::{self, BufRead};

use super::job::{PrefixHasher, ResumableSource, SourceOffset, SourcePosition};
use crate::documents::DocumentBody;

/// The documents of an NDJSON stream, in file order
/// ([`read_ndjson`]).
#[derive(Debug)]
pub struct NdjsonDocuments<R> {
    reader: R,
    hasher: PrefixHasher,
    line: usize,
}

/// Why a line of an NDJSON stream could not be read.
#[derive(Debug, thiserror::Error)]
#[error("NDJSON line {line}: {kind}")]
pub struct NdjsonError {
    /// The 1-based line number.
    pub line: usize,
    /// What went wrong.
    pub kind: NdjsonErrorKind,
}

/// What went wrong on an NDJSON line.
#[derive(Debug, thiserror::Error)]
pub enum NdjsonErrorKind {
    /// Reading the stream failed (including invalid UTF-8).
    #[error("read failed: {0}")]
    Io(#[from] io::Error),
    /// The line is not valid JSON.
    #[error("not valid JSON: {0}")]
    Json(#[from] serde_json::Error),
}

/// The documents of `reader`, one per non-blank line.
pub fn read_ndjson<R: BufRead>(reader: R) -> NdjsonDocuments<R> {
    NdjsonDocuments {
        reader,
        hasher: PrefixHasher::default(),
        line: 0,
    }
}

impl<R> ResumableSource for NdjsonDocuments<R> {
    fn offset(&self) -> SourceOffset {
        self.hasher.offset()
    }

    fn position(&self) -> SourcePosition {
        self.hasher.position()
    }
}

impl<R: BufRead> Iterator for NdjsonDocuments<R> {
    type Item = Result<DocumentBody, NdjsonError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let mut text = String::new();
            match self.reader.read_line(&mut text) {
                Ok(0) => return None,
                Ok(_) => {}
                Err(io) => {
                    self.line += 1;
                    return Some(Err(NdjsonError {
                        line: self.line,
                        kind: io.into(),
                    }));
                }
            }
            self.line += 1;
            self.hasher.update(text.as_bytes());
            if text.ends_with('\n') {
                text.pop();
                if text.ends_with('\r') {
                    text.pop();
                }
            }
            if text.trim().is_empty() {
                continue;
            }
            return Some(
                serde_json::value::RawValue::from_string(text)
                    .map(DocumentBody::from_raw)
                    .map_err(|json| NdjsonError {
                        line: self.line,
                        kind: json.into(),
                    }),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{NdjsonErrorKind, ResumableSource, SourceOffset, read_ndjson};

    #[test]
    fn reads_one_document_per_line_skipping_blank_lines() {
        let input = "{\"_id\":\"a\"}\n\n  \n{\"_id\":\"b\"}\n";
        let mut reader = read_ndjson(input.as_bytes());
        let first = reader.next().unwrap().unwrap();
        assert_eq!(first.as_json(), r#"{"_id":"a"}"#);
        assert_eq!(reader.offset(), SourceOffset::new(12));
        let second = reader.next().unwrap().unwrap();
        assert_eq!(second.as_json(), r#"{"_id":"b"}"#);
        assert_eq!(reader.offset(), SourceOffset::new(input.len() as u64));
        assert!(reader.next().is_none());
    }

    #[test]
    fn reports_the_line_of_invalid_json() {
        let mut docs = read_ndjson("{}\n\n{\n".as_bytes());
        assert!(docs.next().unwrap().is_ok());
        let error = docs.next().unwrap().unwrap_err();
        assert_eq!(error.line, 3);
        assert!(matches!(error.kind, NdjsonErrorKind::Json(_)));
        assert!(docs.next().is_none());
    }
}
