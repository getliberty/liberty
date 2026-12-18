//! Static file serving for the vendored upstream Presentation preview iframe
//! (`vendor/sanity/dev/preview-iframe/dist/`), routed by the intercept proxy
//! for [`super::hosts::PREVIEW_HOST`].
//!
//! - `path`: request path parsing and component-by-component symlink
//!   confinement.
//! - `serve`: serves Vite build outputs with RFC 9110 `GET`/`HEAD` handling
//!   and SPA fallback matching `vercel.json`.

mod path;
mod serve;

pub(super) use serve::serve;
