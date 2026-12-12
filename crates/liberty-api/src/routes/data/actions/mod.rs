//! `/data/actions`: the endpoint and its admission (`handler`), the body
//! as a commit request (`request`) and the wire actions as typed actions
//! (`decode`, `release`, `variant`; `spelling`: the field each
//! named its target by); a refused commit's answer is `commit::failure`.

mod decode;
mod handler;
mod release;
mod request;
mod spelling;
mod variant;

pub(super) use handler::ENDPOINT;
pub(super) use request::execute;
