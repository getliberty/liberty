//! Chunked, resumable bulk import (`Store::import_job`, `Store::import_chunk`,
//! `Store::import_next_chunk`, `Store::finish_import_job`) and the job's
//! asset rows (`assets`).

mod assets;
mod guards;
mod harness;
mod invariants;
mod modes;
mod resume;
