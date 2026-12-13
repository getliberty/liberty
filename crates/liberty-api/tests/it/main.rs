//! End-to-end tests of the API server over real HTTP: one binary, one
//! module per area.

// Expand the store migrations once for this binary. Only opt-in tests
// apply them automatically, still against a fresh database for every test.
static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../liberty-store/migrations");

mod assets_authz;
mod assets_errors;
mod assets_listen;
mod assets_security;
mod assets_upload;
mod assets_upload_admission;
mod cdn;
mod collab;
mod collaboration_comments;
mod comments_setup;
mod comments_tasks;
mod connection;
mod console;
mod control;
mod cors;
mod data;
mod export;
mod grants_read;
mod grants_write;
mod graphql;
mod history;
mod leading_slash;
mod presence;
mod routing;
mod telemetry_admission;
mod telemetry_assets;
mod telemetry_query;
mod telemetry_redaction;
mod telemetry_request;
mod telemetry_write;
mod tls_client;
mod write_access;
