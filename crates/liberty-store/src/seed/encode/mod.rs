//! The CPU stages of an import, before any SQL: validation and system
//! fields of one document (`prepare`), its timestamps (`timestamps`), the
//! bounded batches with their mendoza effects (`batch`) and the binary
//! `COPY` payloads they become (`copy`).

pub(crate) mod batch;
pub(crate) mod copy;
pub(crate) mod prepare;
pub(crate) mod timestamps;
