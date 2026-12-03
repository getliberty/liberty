//! What one HTTP request and one connection may hold of the server
//! (`bounds`: [`HttpLimits`]; `body_memory`: its request text pool's
//! sizing), and how fast their data must move (`data_rate`).

mod body_memory;
mod bounds;
mod data_rate;

pub use bounds::HttpLimits;
pub use data_rate::{BodyReadDeadline, MinDataRate, MinResponseRate};
