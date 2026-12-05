//! Deterministic, server-generated opaque `scopeId` derivation (OQ-28) and variant document id helpers.

use liberty_core::{DocumentId, DocumentVariant, ReleaseId, VariantId};
use sha2::{Digest, Sha256};

use super::error::VariantError;
use super::model::VariantBundle;

/// Domain separation prefix for opaque `scopeId` hashing (OQ-28).
const SCOPE_HASH_DOMAIN: &[u8] = b"liberty:variant-scope:v1\0";
/// Number of SHA-256 bytes encoded into a `scopeId` (10 bytes = 80 bits = 20 hex chars).
const SCOPE_HASH_BYTES: usize = 10;

/// Computes the deterministic, server-generated opaque `scopeId` for
/// `(variant_id, bundle)` (OQ-28).
///
/// Streams a length-prefixed, domain-separated tuple
/// `(SCOPE_HASH_DOMAIN, variant_id, bundle_kind, release_id)` directly into
/// [`Sha256`] with zero intermediate hashing allocations, and encodes the first
/// 10 bytes (80 bits) as 20 lowercase hexadecimal characters (`[0-9a-f]{20}`).
/// Lowercase hex is always a valid [`ReleaseId`] segment and can never collide
/// with reserved perspective names `"drafts"` or `"published"`.
///
/// Cost: `O(|variant_id| + |release_id|)`.
pub(super) fn derive_scope_id(
    variant_id: &VariantId,
    bundle: &VariantBundle,
) -> Result<ReleaseId, VariantError> {
    let (kind, release): (&[u8], &[u8]) = match bundle {
        VariantBundle::Published => (b"published", b""),
        VariantBundle::Drafts => (b"drafts", b""),
        VariantBundle::Release(id) => (b"release", id.as_str().as_bytes()),
    };
    let mut hasher = Sha256::new();
    hasher.update(SCOPE_HASH_DOMAIN);
    update_len_prefixed(&mut hasher, variant_id.as_str().as_bytes());
    update_len_prefixed(&mut hasher, kind);
    update_len_prefixed(&mut hasher, release);

    let digest = hasher.finalize();
    let hex = hex::encode(&digest[..SCOPE_HASH_BYTES]);
    ReleaseId::try_new(hex).map_err(|err| VariantError::InvalidDocumentId(err.into()))
}

/// Computes `(scope_id, versions.<scopeId>.<publishedId>)` in a single hash,
/// rejecting non-published base ids.
///
/// Cost: `O(|variant_id| + |release_id| + |published_id|)`.
pub(super) fn variant_target(
    published_id: &DocumentId,
    variant_id: &VariantId,
    bundle: &VariantBundle,
) -> Result<(ReleaseId, DocumentId), VariantError> {
    if !matches!(published_id.variant(), DocumentVariant::Published) {
        return Err(VariantError::InvalidPublishedId {
            id: published_id.clone(),
        });
    }
    let scope = derive_scope_id(variant_id, bundle)?;
    let doc_id = published_id
        .try_version(scope.clone())
        .map_err(VariantError::InvalidDocumentId)?;
    Ok((scope, doc_id))
}

/// Computes `versions.<scopeId>.<publishedId>`, rejecting non-published base ids.
///
/// Cost: `O(|variant_id| + |release_id| + |published_id|)`.
pub(super) fn variant_document_id(
    published_id: &DocumentId,
    variant_id: &VariantId,
    bundle: &VariantBundle,
) -> Result<DocumentId, VariantError> {
    variant_target(published_id, variant_id, bundle).map(|(_, id)| id)
}

fn update_len_prefixed(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}
