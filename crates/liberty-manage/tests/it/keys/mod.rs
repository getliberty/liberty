//! The key registry over a real store and real key files: rotation
//! (`rotate`), the re-wrap job (`rewrap`), retirement (`retire`) and the key
//! files themselves (`files`), start-up on an install without an active key
//! (`upgrade`); `support` writes the key files and seals the hooks.

mod files;
mod retire;
mod rewrap;
mod rotate;
mod support;
mod upgrade;
