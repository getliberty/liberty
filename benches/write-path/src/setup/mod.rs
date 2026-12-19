//! A run's database: created, installed, seeded, dropped.

mod db;
pub(crate) mod docgen;
mod schema;
mod seed;

pub(crate) use db::{Backends, BenchDb};
pub(crate) use schema::{SchemaSpec, install};
pub(crate) use seed::seed;
