//! The two ways a client reaches the server: stdio (`stdio.rs`, one
//! token's principal for the connection) and streamable HTTP (`http.rs`,
//! every request authenticated), with the same tools.

mod http;
mod stdio;

pub use http::{HttpConfig, HttpResponse, McpHttpService, streamable_http};
pub use stdio::serve_stdio;
