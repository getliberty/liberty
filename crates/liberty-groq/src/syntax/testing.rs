//! Test helpers for the crate's unit tests.

use super::ast::Program;
use super::error::SyntaxError;
use super::parse_in;
use crate::GroqVersion;

/// Parses a GROQ 1.x query: the tests' shorthand for [`parse_in`].
pub(crate) fn parse(src: &str) -> Result<Program, SyntaxError> {
    parse_in(src, GroqVersion::Modern)
}
