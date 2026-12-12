//! SSE framing for single-line JSON. A mutation's data is already checked
//! once at log decode and shared by every authorized subscriber.

use axum::body::Bytes;

/// O(id length + chunk count), independent of the bytes in the document.
/// Only the listener encoder produces these chunks. Raw log fragments have
/// no CR/LF and bodies are compact JSON. Keep them out of the header.
pub(super) fn mutation(name: &str, id: &str, data: &[Bytes]) -> Option<Vec<Bytes>> {
    let mut parts = Vec::with_capacity(data.len() + 2);
    parts.push(Bytes::from(prefix(name, Some(id))?));
    parts.extend_from_slice(data);
    parts.push(Bytes::from_static(b"\n\n"));
    Some(parts)
}

pub(super) fn prefix(name: &str, id: Option<&str>) -> Option<String> {
    if name.contains(['\n', '\r']) {
        return None;
    }
    match id {
        Some(id) if id.contains(['\n', '\r', '\0']) => None,
        Some(id) => Some(format!("event: {name}\nid: {id}\ndata: ")),
        None => Some(format!("event: {name}\ndata: ")),
    }
}

/// Exercise the production framer on synthetic, single-line JSON chunks.
#[cfg(feature = "testing")]
pub fn frame_mutation(name: &str, id: &str, data: &[Bytes]) -> Option<Vec<Bytes>> {
    mutation(name, id, data)
}
