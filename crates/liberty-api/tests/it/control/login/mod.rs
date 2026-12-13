//! Password login, CLI `?url=` redirect, Bearer session lifecycle, `/users/me`
//! roles and `/projects/{id}` members.

mod access_requests;
mod cli_redirect;
mod cors;
mod harness;
mod oidc;
mod password;
mod permissions;
mod projects;
mod sessions;
mod throttle;
