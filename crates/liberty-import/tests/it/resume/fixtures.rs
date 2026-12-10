//! Export tars and a reader that dies part-way, as a killed process's input.

use std::io::{self, Cursor, Read};

use serde_json::json;
use tar::{Builder, Header};

use crate::support::{png, sha1_of};

/// An uncompressed export tar whose `data.ndjson` holds `docs`.
pub(super) fn export_tar(docs: &[String]) -> Vec<u8> {
    export_tar_with(docs, &[])
}

/// An uncompressed export tar whose `data.ndjson` holds `docs`, then the
/// `files` (`(path under export/, bytes)`).
pub(super) fn export_tar_with(docs: &[String], files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut ndjson = docs.join("\n");
    ndjson.push('\n');
    let mut builder = Builder::new(Vec::new());
    let entries = std::iter::once(("data.ndjson".to_owned(), ndjson.into_bytes()));
    for (path, bytes) in entries.chain(files.iter().cloned()) {
        let mut header = Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, format!("export/{path}"), bytes.as_slice())
            .unwrap();
    }
    builder.into_inner().unwrap()
}

/// Reads `bytes`, then fails as a killed process's input would end.
pub(super) struct DiesAfter {
    inner: Cursor<Vec<u8>>,
    left: usize,
}

/// The offset halfway through one tar entry, for short reads and I/O errors.
pub(super) fn midpoint(bytes: &[u8], entry: usize) -> usize {
    let mut archive = tar::Archive::new(bytes);
    let interrupted = archive.entries().unwrap().nth(entry).unwrap().unwrap();
    usize::try_from(interrupted.raw_file_position() + interrupted.size() / 2).unwrap()
}

impl DiesAfter {
    /// Cut the input stream halfway through the selected tar entry.
    pub(super) fn halfway(bytes: &[u8], entry: usize) -> Self {
        let left = midpoint(bytes, entry);
        Self {
            inner: Cursor::new(bytes.to_vec()),
            left,
        }
    }
}

impl Read for DiesAfter {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            return Err(io::Error::other("killed"));
        }
        let take = buf.len().min(self.left);
        let n = self.inner.read(&mut buf[..take])?;
        self.left -= n;
        Ok(n)
    }
}

/// Exported documents; their timestamps are kept (Q4), so a resumed and an
/// uninterrupted import write equal bodies apart from `_rev`.
pub(super) fn docs(title: &str) -> Vec<String> {
    (0..120)
        .map(|i| {
            json!({"_id": format!("doc-{i:03}"), "_type": "t", "title": title, "n": i,
                "_createdAt": "2020-01-01T00:00:00Z", "_updatedAt": "2020-01-02T00:00:00Z"})
            .to_string()
        })
        .collect()
}

/// A published document, a draft and another document, each with a distinct
/// image. System rows exercise the two paths that skip documents.
pub(super) fn documents_with_images() -> (Vec<String>, Vec<(String, Vec<u8>)>) {
    let (png, _) = png();
    let mut docs = Vec::new();
    let mut files = Vec::new();
    for (i, id) in ["doc-0", "drafts.doc-0", "doc-2"].into_iter().enumerate() {
        let mut bytes = png.clone();
        bytes.extend(std::iter::repeat_n(u8::try_from(i).unwrap(), 3 << 10));
        let sha = sha1_of(&bytes);
        docs.push(
            json!({"_id": id, "_type": "t",
                "_createdAt":"2020-01-01T00:00:00Z", "_updatedAt":"2020-01-02T00:00:00Z",
                "image": {"_sanityAsset": format!("image@file://./images/{sha}-1x1.png")}})
            .to_string(),
        );
        files.push((format!("images/{sha}-1x1.png"), bytes));
    }
    docs.push(json!({"_id":"_.groups.editors","_type":"system.group"}).to_string());
    docs.push(json!({"_id":"_.retention.x","_type":"system.retention"}).to_string());
    (docs, files)
}
