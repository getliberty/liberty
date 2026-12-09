//! Unit tests of [`AccessGenerations`](super::AccessGenerations) over an
//! in-memory source (`table`): followed projects (`generations`) and
//! followed sessions (`sessions`), and the trust their cached credentials
//! need from recent passes (`trust`).

mod generations;
mod sessions;
mod table;
mod trust;
