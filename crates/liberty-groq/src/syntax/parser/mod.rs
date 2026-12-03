//! A Pratt parser from tokens to the surface AST.
//!
//! The grammar and binding powers are ported from groq-js `rawParser.js` and
//! the GROQ spec (§10 precedence and associativity).

mod call;
mod cursor;
mod func_decl;
mod infix;
mod object;
mod postfix;
mod precedence;
mod primary;
mod program;

pub(crate) use program::parse_in;
