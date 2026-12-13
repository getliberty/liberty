//! End-to-end HTTP integration tests for Comments v2
//! (`/v{v}/collaboration/comments/*`) and Studio v7 zero-config readiness
//! (`organizationId` on `/projects/{id}`, `sanityUserId` on `/users/me` &
//! `/users/{ids}`).

mod anchors;
mod audit;
mod authz;
mod client_parity;
mod crud;
mod harness;
mod listen;
mod reservation;
mod telemetry;
