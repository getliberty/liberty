//! Control-plane shapes Studio reads at boot: users, projects, datasets,
//! grants, key-value settings, preferences, embeddings settings and auth.

pub mod acl;
pub mod auth;
pub mod comments;
pub mod dataset;
pub mod embeddings;
pub mod keyvalue;
pub mod login;
pub mod preference;
pub mod project;
pub mod user;
