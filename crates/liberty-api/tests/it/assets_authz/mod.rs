//! The authz matrix of the asset CDN and upload routes (M4 Task A14; human
//! review: authz):
//!
//! - CDN reads (`GET`/`HEAD` `/images/…`, `/files/…`): every route ×
//!   principal × dataset × host × method, generated from `table::RULES`.
//! - Asset uploads (`POST` `/{version}/assets/{images,files}/{dataset}`):
//!   every route × principal × dataset, deduplicated re-uploads, and host
//!   scoping, generated from `upload_table::upload_rules()`.
//!
//! Each rule says where its answer comes from: a decision, or
//! `unverified: <fixture>` naming the fixture that will settle it.
//!
//! # Modules
//!
//! - `table`: the CDN read dimensions, answers, tokens and rules.
//! - `cells`: every CDN read cell requested and checked; CORS preflight.
//! - `headers`: `Authorization` header shapes and `X-Sanity-Project-ID`
//!   steering on CDN reads.
//! - `upload_table`: the upload dimensions, answers and rules.
//! - `upload_cells`: every upload cell and deduplicated re-uploads over real
//!   sessions and tokens.
//! - `upload_scoping`: CDN host, foreign project host, and global host
//!   `X-Sanity-Project-ID` isolation on upload routes.
//! - `strangers`: a session holding no role in the project reads its
//!   assets as anonymous.
//!
//! Signed URLs are not implemented: their rows join with the audit row
//! `assets/cdn-private-auth`.

mod cells;
mod headers;
mod strangers;
mod table;
mod upload_cells;
mod upload_scoping;
mod upload_table;
