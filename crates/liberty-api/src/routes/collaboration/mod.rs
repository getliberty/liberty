//! Collaboration endpoints (`/v{v}/collaboration/*`), currently serving
//! Comments **v2** (`comments/*`, Studio v7 & `@sanity/client`
//! `collaboration.comments`) backed by organization-scoped
//! `public.collaboration_stores`.
//!
//! **V1/V2 isolation invariant:** this family reads and writes ONLY through
//! [`liberty_store::CollaborationStoreHandle`] (`dataset_id <= -1`), disjoint
//! from `public.datasets` (`dataset_id >= 1`) and Comments **v1** (`routes::comments`
//! and `<dataset>-comments` addon datasets). Shared Content Lake primitives
//! (`PgSource`, `commit_collaboration`, `commit_collaboration_thread`,
//! `liberty_listen`, `routes::data::engine`, `routes::data::listen`) are
//! consumed solely through their typed interfaces.

mod comments;
mod request;
mod scope;

pub(crate) use comments::ENDPOINTS;
