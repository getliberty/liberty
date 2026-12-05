//! GraphQL operation → parameterized GROQ compiler (`MG2`).

mod clause;
mod compiler;
mod cost;
mod limit;
mod params;
mod projection;
mod root;
mod shape;
mod shape_groq;
mod values;

pub use compiler::{CompiledQuery, OperationDocument, Variables, compile};
