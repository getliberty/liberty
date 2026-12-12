//! Comments **v1** addon endpoint family (`POST /v{v}/comments/{dataset}/setup`,
//! M5 Task C1): provisions the private `<dataset>-comments`
//! addon dataset in `public.datasets` (`dataset_id >= 1`, `public.dataset_addons`).
//!
//! **V1/V2 isolation invariant:** this family owns ONLY Comments v1 addon
//! provisioning (`catalog::Addons`). Comments **v2** (`/v{v}/collaboration/comments/*`,
//! Studio v7) lives strictly in `routes::collaboration` and stores `sanity.comment`
//! documents in organization-scoped `public.collaboration_stores` (`dataset_id <= -1`).
//! Never mix v1 addon provisioning with v2 collaboration handlers.
//!
//! # Modules
//!
//! - `endpoints`: the family's [`ENDPOINTS`] table.
//! - `setup`: `POST /v{v}/comments/{dataset}/setup`.

mod endpoints;
mod setup;

pub(super) use endpoints::ENDPOINTS;
