//! [`Frame`]: one `mutation` event as the endpoint writes it, its `data`
//! JSON as shared chunks. This crate does not frame SSE: the endpoint
//! writes `event:`, `id:` and `data:` around these bytes without copying
//! them per listener.

use bytes::Bytes;
use liberty_core::{DocumentVariant, Timestamp};
use smallvec::SmallVec;

/// One `mutation` event.
#[derive(Debug, Clone)]
pub struct Frame {
    id: Bytes,
    data: SmallVec<[Bytes; 8]>,
    committed_at: Timestamp,
    draft: bool,
}

impl Frame {
    pub(crate) fn mutation(
        id: Bytes,
        data: SmallVec<[Bytes; 8]>,
        committed_at: Timestamp,
        variant: &DocumentVariant,
    ) -> Self {
        Self {
            id,
            data,
            committed_at,
            draft: matches!(variant, DocumentVariant::Draft),
        }
    }

    /// Whether this change concerns a draft. Live listeners can select its
    /// invalidation tag without parsing the event id or decoding the payload.
    pub fn is_draft(&self) -> bool {
        self.draft
    }

    /// The SSE event name.
    pub fn event(&self) -> &'static str {
        "mutation"
    }

    /// The SSE `id:` (`<transactionId>#<documentId>`), the resume token.
    pub fn id(&self) -> &Bytes {
        &self.id
    }

    /// The `data:` JSON in chunks; concatenated they are one line.
    pub fn data(&self) -> &[Bytes] {
        &self.data
    }

    /// When the transaction committed (the delivery lag's start).
    pub fn committed_at(&self) -> Timestamp {
        self.committed_at
    }
}
