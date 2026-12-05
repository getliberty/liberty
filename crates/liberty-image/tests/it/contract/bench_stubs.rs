//! Bench targets that are still stubs refuse to run and name the task that
//! builds them (an error, never a silent empty run). No stub is left: the
//! `metadata` bench landed with M4 Task A2, so this file has no cases. The
//! coordinator deletes it together with its `mod bench_stubs;` line in
//! `contract/mod.rs` (an A0-owned file).
