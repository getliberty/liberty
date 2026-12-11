//! `token.list`, `token.create`, `token.delete` and `token.rotate`
//! (task MA3) through the service pipeline over a real store: the
//! lifecycle, dry runs, audit rows, input refusals and a rollback
//! (`commands`), who may run them and the role ceiling (`access`), the
//! delete confirmation (`confirm`) and a robot replacing its own token
//! (`rotate`); `support` builds the inputs.

mod access;
mod commands;
mod confirm;
mod rotate;
mod support;
