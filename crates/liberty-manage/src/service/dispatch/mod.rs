//! Dispatch by catalog name (`named`), selected-project Content MCP
//! read/write dispatch (`content`), and `groq.explain` dispatch (`explain`).

mod content;
mod explain;
mod named;

pub(crate) use content::{ProjectReads, content_runner, content_write_runner};
pub(crate) use explain::{GroqExplainerBinding, groq_explain_runner};
pub(crate) use named::{Runner, invitation_runner, runner};
