//! [`Aad`]: the row a sealed secret belongs to, and the additional data each
//! encryption layer authenticates.
//!
//! The two layers use distinct labels so that their additional data can
//! never coincide, and the wrapping layer also binds the key id:
//!
//! - data: `"liberty/sealed/data\0" ‖ version ‖ row`
//! - data key: `"liberty/sealed/key\0" ‖ version ‖ len(id) ‖ id ‖ row`
//!
//! `row` is `(table, row id, column)`, each part prefixed with its length (8
//! bytes, big-endian), so no two rows share an encoding.

use liberty_core::KeyId;

use super::sealed::VERSION;

const DATA_LABEL: &[u8] = b"liberty/sealed/data\0";
const KEY_LABEL: &[u8] = b"liberty/sealed/key\0";

/// The row a ciphertext belongs to, authenticated with it: a ciphertext
/// copied to another table, row or column does not open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Aad(Vec<u8>);

impl Aad {
    /// `(table, row id, column)`; `table` and `column` are code, never input.
    pub fn row(table: &'static str, row_id: &str, column: &'static str) -> Self {
        let mut bytes = Vec::with_capacity(24 + table.len() + row_id.len() + column.len());
        for part in [table, row_id, column] {
            bytes.extend_from_slice(&(part.len() as u64).to_be_bytes());
            bytes.extend_from_slice(part.as_bytes());
        }
        Self(bytes)
    }

    /// The additional data of the secret's own encryption.
    pub(crate) fn for_data(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(DATA_LABEL.len() + 1 + self.0.len());
        bytes.extend_from_slice(DATA_LABEL);
        bytes.push(VERSION);
        bytes.extend_from_slice(&self.0);
        bytes
    }

    /// The additional data of the data key's wrapping under `key_id`.
    pub(crate) fn for_key(&self, key_id: &KeyId) -> Vec<u8> {
        let id = key_id.as_str().as_bytes();
        let mut bytes = Vec::with_capacity(KEY_LABEL.len() + 9 + id.len() + self.0.len());
        bytes.extend_from_slice(KEY_LABEL);
        bytes.push(VERSION);
        bytes.extend_from_slice(&(id.len() as u64).to_be_bytes());
        bytes.extend_from_slice(id);
        bytes.extend_from_slice(&self.0);
        bytes
    }
}
