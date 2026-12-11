//! `cors.list`, `cors.add` and `cors.delete` through the service pipeline
//! over a real store: the lifecycle, dry runs, audit rows and refusals
//! (`commands`), who may run them (`access`), the delete confirmation
//! (`confirm`), and the origin model itself (`properties`); `support`
//! builds the inputs.

mod access;
mod commands;
mod confirm;
mod properties;
mod support;
