//! Tenancy: every command against another tenant's ids, as a property over
//! random tenants (`properties`), with one case per catalog command
//! (`cases`, webhook inputs in `hook_inputs`) over stored worlds (`world`).

mod cases;
mod content_cases;
mod hook_inputs;
mod instance_cases;
mod properties;
mod world;
