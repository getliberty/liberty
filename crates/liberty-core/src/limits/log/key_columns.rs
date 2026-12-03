//! [`KeyColumnBounds`]: the longest values the store keeps in B-tree key
//! columns, and the sort-key length its order indexes derive from them
//! (audit `store/unbounded-btree-key-columns`).

use crate::id::{MAX_DOCUMENT_ID_BYTES, MAX_PROJECT_ID_BYTES};

/// Lengths of the values the store indexes with B-tree keys. Constants,
/// never configured: the store's indexes are sized to them (a longer value
/// would fail inside PostgreSQL as a 500, `index row size … exceeds btree
/// version 4 maximum 2704`), so a configured value could only break writes.
/// Both the write path (`_type`, `transactionId`) and the management plane
/// (`cors_origins.origin`, checked in `CorsOrigin::parse` and
/// `ManageCatalog::add_cors_origin`) refuse a longer value before any SQL.
///
/// Sanity documents no limit on `_type`, `transactionId` or CORS origins
/// (`@sanity/client` checks only that `_type` is a string; Studio sends UUID
/// transaction ids and schema type names); the values are Liberty's,
/// unverified until the reference-oracle cases are recorded.
#[derive(Debug)]
pub enum KeyColumnBounds {}

impl KeyColumnBounds {
    /// The longest `_type` a written document may have, in bytes (the
    /// `documents.type` column, a key of `documents_type_id`,
    /// `documents_type_upd`, `documents_type_base` and every sort-key
    /// index).
    pub const MAX_TYPE_BYTES: usize = 256;
    /// The longest `transactionId`, in bytes (a key column of every `txn_*`
    /// table: `txn_index`, `txn_pending`, `txn_seq`, `txn_log` and
    /// `txn_docs`, whose key also holds `prev_rev`).
    pub const MAX_TRANSACTION_ID_BYTES: usize = 128;
    /// The longest sort key an order index of one stored key holds, in
    /// bytes (`liberty_sql.groq_sort_key_bytes`); a longer one is indexed
    /// by its id instead (the store's `pushdown::long_key`).
    ///
    /// A B-tree index row is at most 2,704 bytes (`BTMaxItemSize`). That
    /// index's row (no `NULL` column, so no null bitmap) is an 8-byte tuple header,
    /// `dataset_id` (4), then `type`, the key and `id`, each a 4-byte
    /// varlena header plus its bytes, the key and `id` aligned to 4 (at most
    /// 3 padding bytes each): at most `30 + type + key + id` bytes, so the
    /// key may take what the longest `type` and id leave. Measured on
    /// PostgreSQL 18 with incompressible values (store test
    /// `widest_admitted_row_fits_the_key_index`): the widest admitted row
    /// fits, and one with a `type` 8 bytes longer does not (the arithmetic
    /// gives +4 fits, +5 does not). PostgreSQL may
    /// compress a long key inside the index, so the bound is conservative.
    pub const MAX_SORT_KEY_BYTES: usize =
        BTREE_MAX_ROW_BYTES - SORT_KEY_ROW_OVERHEAD - Self::MAX_TYPE_BYTES - MAX_DOCUMENT_ID_BYTES;
    /// The longest CORS origin a project may store, in bytes (the
    /// `cors_origins.origin` column, a key of `UNIQUE (project_id, origin)`).
    ///
    /// Sanity publishes no limit; 2,048 bytes matches the webhook URL bound
    /// and leaves ample room below PostgreSQL's 2,704-byte B-tree row limit
    /// alongside a 32-byte `project_id` (`19 + 32 + 2,048 = 2,099 <= 2,704`).
    /// Unverified until recorded against Sanity's projects API.
    pub const MAX_CORS_ORIGIN_BYTES: usize = 2048;
    /// The longest user e-mail address accepted (`public.users.email`,
    /// indexed by `users_email_lower` on `lower(email) COLLATE "C"`).
    ///
    /// Matches RFC 3696 errata's 254-byte practical SMTP path limit, well
    /// below PostgreSQL's 2,704-byte B-tree row limit.
    pub const MAX_EMAIL_BYTES: usize = 254;
}

/// `BTMaxItemSize` of PostgreSQL's 8 KiB page (B-tree version 4).
const BTREE_MAX_ROW_BYTES: usize = 2704;

/// Bytes of a sort-key index row besides `type`, the key and `id`: tuple
/// header 8, `dataset_id` 4, three varlena headers 12, two alignment pads 6.
const SORT_KEY_ROW_OVERHEAD: usize = 30;

/// Unaligned worst-case bytes of a `cors_origins` `UNIQUE (project_id, origin)`
/// index row besides `project_id` and `origin`: tuple header 8, two varlena
/// headers 8, one alignment pad 3 (sufficient against `BTREE_MAX_ROW_BYTES`
/// because 2,704 is 8-byte aligned; the actual `MAXALIGN` tuple size for a
/// 32-byte `project_id` and 2,048-byte `origin` is 2,096 bytes).
const CORS_ORIGIN_ROW_OVERHEAD: usize = 19;

/// Bytes of a `users_email_lower` single-column B-tree index row besides the
/// lowercased e-mail bytes: tuple header 8, one varlena header 4.
const EMAIL_ROW_OVERHEAD: usize = 12;

const _: () = assert!(
    CORS_ORIGIN_ROW_OVERHEAD + MAX_PROJECT_ID_BYTES + KeyColumnBounds::MAX_CORS_ORIGIN_BYTES
        <= BTREE_MAX_ROW_BYTES
);
const _: () = assert!(EMAIL_ROW_OVERHEAD + KeyColumnBounds::MAX_EMAIL_BYTES <= BTREE_MAX_ROW_BYTES);
