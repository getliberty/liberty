//! One delivery: the request a message sends ([`Delivery`], signed by
//! [`Signer`]), the stored hook it is sent for ([`HookProfile`]) and how
//! an attempt ends ([`Outcome`], [`RetryPolicy`]).
//!
//! - `payload`: [`Delivery`], the headers and body of one attempt.
//! - `signature`: [`Signer`], the `sanity-webhook-signature` header.
//! - `profile`: [`HookProfile`], a stored hook opened, checked and
//!   compiled.
//! - `outcome`: [`Outcome`] and the [`RetryPolicy`].

mod outcome;
mod payload;
mod profile;
mod signature;

pub use outcome::{Outcome, Response, RetryPolicy, TransportFailure};
pub use payload::{Delivery, DeliveryError, DeliveryRequest, serialized};
pub use profile::{HookProfile, ProfileError};
pub use signature::{SIGNATURE_HEADER, Signer};
