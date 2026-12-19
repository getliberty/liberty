//! Streaming every generated document into `documents` with one `COPY`.

use anyhow::Result;
use sqlx::PgConnection;

use super::document::document;
use super::layout::Layout;

pub const PROJECT: &str = "spikeproj";
pub const DATASET: &str = "production";

/// Escape for `COPY ... FROM STDIN` text format.
fn push_copy_field(buf: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '\\' => buf.push_str("\\\\"),
            '\t' => buf.push_str("\\t"),
            '\n' => buf.push_str("\\n"),
            '\r' => buf.push_str("\\r"),
            _ => buf.push(c),
        }
    }
}

/// Streams all documents into `documents` with one `COPY`. Returns total JSON bytes.
pub async fn load(conn: &mut PgConnection, layout: &Layout) -> Result<u64> {
    let mut copy = conn
        .copy_in_raw(
            "COPY documents (project, dataset, id, type, rev, seq, updated_at, doc) FROM STDIN",
        )
        .await?;
    let mut buf = String::with_capacity(4 << 20);
    let mut bytes = 0u64;
    for k in 0..layout.total() {
        let g = document(layout, k)?;
        let json = g.doc.to_string();
        bytes += json.len() as u64;
        buf.push_str(PROJECT);
        buf.push('\t');
        buf.push_str(DATASET);
        buf.push('\t');
        buf.push_str(&g.id);
        buf.push('\t');
        buf.push_str(g.ty);
        buf.push('\t');
        buf.push_str(&g.rev);
        buf.push('\t');
        buf.push_str(&(k + 1).to_string());
        buf.push('\t');
        buf.push_str(&g.updated_at);
        buf.push('\t');
        push_copy_field(&mut buf, &json);
        buf.push('\n');
        if buf.len() > (2 << 20) {
            copy.send(buf.as_bytes()).await?;
            buf.clear();
        }
        if k > 0 && k % 100_000 == 0 {
            crate::progress(&format!("  copied {k} documents"));
        }
    }
    if !buf.is_empty() {
        copy.send(buf.as_bytes()).await?;
    }
    copy.finish().await?;
    Ok(bytes)
}
