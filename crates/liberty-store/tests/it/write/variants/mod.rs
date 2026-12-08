//! Content variant actions committed through `Store::commit` (M5-V2):
//! definition CRUD, multi-action batch read-your-own-writes, atomicity,
//! and family-lock serialization of concurrent variant writes.

mod batch;
mod definitions;
mod support;
