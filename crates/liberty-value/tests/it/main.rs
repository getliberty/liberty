//! Integration tests for `liberty-value`.

mod edit;
mod large_objects;
mod numbers;
mod parse_limits;
mod rope_properties;
mod roundtrip_properties;
mod scaling;

use liberty_value::Value;

/// Parses test JSON that is known to be valid.
fn parse(text: &str) -> Value {
    text.parse()
        .unwrap_or_else(|error| panic!("test JSON {text:?}: {error}"))
}
