//! `/data/mutate`: the endpoint and its admission (`handler`), the body
//! and URL parameters as a commit request (`request`) and the 200 answer
//! (`response`); a refused commit's answer is `commit::failure`.

mod handler;
mod request;
mod response;

pub(super) use handler::{ENDPOINT, PROJECT_PATH_ENDPOINT};
