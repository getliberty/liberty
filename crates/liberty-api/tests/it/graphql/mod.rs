//! End-to-end GraphQL API deploy, validation, HEAD headers, authz, execution
//! and cost-limit tests over real HTTP and PostgreSQL (Task MG3).

mod deploy;
mod execute;
mod fixture;
mod pipeline;
mod security;
mod strangers;
mod url_params;
