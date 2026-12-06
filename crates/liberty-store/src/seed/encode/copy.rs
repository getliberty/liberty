//! `COPY … FROM STDIN (FORMAT binary)` payloads: no per-row statement and
//! no text escaping of JSON. One payload holds one import batch, so its
//! size is bounded by the batch (see `seed::encode::batch`).
//!
//! Binary layout (PostgreSQL `COPY` docs, binary format): a 19-byte header,
//! then per row an `i16` field count and per field an `i32` length and the
//! type's binary send form (`int4`: 4 bytes big-endian; `text` and `json`:
//! the UTF-8 bytes; `jsonb`: the version byte 1 and the UTF-8 bytes;
//! `timestamptz`: `i64` microseconds since 2000-01-01 UTC), then an `i16`
//! -1 trailer.

use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::error::StoreError;

const HEADER: &[u8] = b"PGCOPY\n\xff\r\n\0\0\0\0\0\0\0\0\0";
const TRAILER: i16 = -1;
/// 2000-01-01T00:00:00Z, PostgreSQL's timestamp epoch, as a Unix time.
const PG_EPOCH_UNIX: i64 = 946_684_800;

/// A binary `COPY` payload under construction. Field encoders take the id
/// of the document the row belongs to, for error messages.
#[derive(Debug)]
pub(crate) struct BinaryRows {
    buffer: Vec<u8>,
}

impl BinaryRows {
    pub(crate) fn with_capacity(bytes: usize) -> Self {
        let mut buffer = Vec::with_capacity(bytes + HEADER.len() + 2);
        buffer.extend_from_slice(HEADER);
        Self { buffer }
    }

    /// Starts a row of `fields` fields.
    pub(crate) fn row(&mut self, fields: i16) {
        self.buffer.extend_from_slice(&fields.to_be_bytes());
    }

    /// An `int4` field (4 bytes, never over the field limit).
    pub(crate) fn int4(&mut self, value: i32) {
        self.buffer.extend_from_slice(&4_i32.to_be_bytes());
        self.buffer.extend_from_slice(&value.to_be_bytes());
    }

    /// A `uuid` field (16 raw bytes).
    pub(crate) fn uuid(&mut self, value: Uuid) {
        self.buffer.extend_from_slice(&16_i32.to_be_bytes());
        self.buffer.extend_from_slice(value.as_bytes());
    }

    /// A `bytea` field (raw bytes); PostgreSQL limits a field to `i32::MAX` bytes.
    pub(crate) fn bytea(&mut self, value: &[u8], id: &str) -> Result<(), StoreError> {
        let len = i32::try_from(value.len()).map_err(|error| StoreError::InvalidDocument {
            id: id.to_owned(),
            reason: format!(
                "a field of {} bytes exceeds the 2 GiB COPY field limit ({error})",
                value.len()
            ),
        })?;
        self.buffer.extend_from_slice(&len.to_be_bytes());
        self.buffer.extend_from_slice(value);
        Ok(())
    }

    /// A `text` or `json` field (both send their UTF-8 bytes); PostgreSQL
    /// limits a field to `i32::MAX` bytes.
    pub(crate) fn text(&mut self, value: &str, id: &str) -> Result<(), StoreError> {
        self.bytea(value.as_bytes(), id)
    }

    /// A `jsonb` field: the format version byte 1, then the JSON text.
    pub(crate) fn jsonb(&mut self, value: &str, id: &str) -> Result<(), StoreError> {
        let len = value
            .len()
            .checked_add(1)
            .and_then(|len| i32::try_from(len).ok())
            .ok_or_else(|| StoreError::InvalidDocument {
                id: id.to_owned(),
                reason: format!(
                    "a field of {} bytes exceeds the 2 GiB COPY field limit",
                    value.len()
                ),
            })?;
        self.buffer.extend_from_slice(&len.to_be_bytes());
        self.buffer.push(1);
        self.buffer.extend_from_slice(value.as_bytes());
        Ok(())
    }

    /// A `timestamptz` field: microseconds since 2000-01-01 UTC.
    pub(crate) fn timestamptz(&mut self, at: OffsetDateTime, id: &str) -> Result<(), StoreError> {
        let micros = at.unix_timestamp_nanos() / 1_000 - i128::from(PG_EPOCH_UNIX) * 1_000_000;
        let micros = i64::try_from(micros).map_err(|error| StoreError::InvalidDocument {
            id: id.to_owned(),
            reason: format!("timestamp {at} is outside the PostgreSQL range ({error})"),
        })?;
        self.buffer.extend_from_slice(&8_i32.to_be_bytes());
        self.buffer.extend_from_slice(&micros.to_be_bytes());
        Ok(())
    }

    /// The finished payload.
    pub(crate) fn finish(mut self) -> Vec<u8> {
        self.buffer.extend_from_slice(&TRAILER.to_be_bytes());
        self.buffer
    }
}

/// Runs `statement` (`COPY … FROM STDIN (FORMAT binary)`) with `payload`.
pub(crate) async fn copy_in(
    conn: &mut PgConnection,
    statement: &str,
    payload: Vec<u8>,
) -> Result<(), StoreError> {
    let mut copy = conn.copy_in_raw(statement).await?;
    copy.send(payload).await?;
    copy.finish().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use time::OffsetDateTime;

    use super::{BinaryRows, HEADER, PG_EPOCH_UNIX};

    #[test]
    fn timestamps_count_microseconds_from_2000() {
        let epoch = OffsetDateTime::from_unix_timestamp(PG_EPOCH_UNIX).unwrap();
        let later = epoch + time::Duration::microseconds(1_500_001);
        let mut rows = BinaryRows::with_capacity(0);
        rows.row(2);
        rows.timestamptz(epoch, "a").unwrap();
        rows.timestamptz(later, "a").unwrap();
        let payload = rows.finish();
        let body = &payload[HEADER.len()..];
        assert_eq!(&body[..2], &2_i16.to_be_bytes());
        assert_eq!(&body[2..6], &8_i32.to_be_bytes());
        assert_eq!(&body[6..14], &0_i64.to_be_bytes());
        assert_eq!(&body[18..26], &1_500_001_i64.to_be_bytes());
        assert_eq!(&body[26..], &(-1_i16).to_be_bytes());
    }
}
