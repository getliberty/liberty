//! Webhooks over HTTP, as the webhooks API and `sanity hooks list|delete|logs|attempt`
//! call them (`/v2025-08-04/hooks/projects/<p>`): the shapes the CLI
//! reads (`shapes`), the delivery log (`logs`), and the refusals: the SSRF guard, a taken name,
//! foreign and missing hooks, roles, and an instance without a key file
//! (`refusals`). `support` builds the server. Human review: auth,
//! secrets, SSRF.

mod logs;
mod refusals;
mod shapes;
pub(crate) mod support;
