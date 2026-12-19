//! Parsing and compiling any query text never panics, in every GROQ
//! version and mode the query and listen endpoints accept, and a refusal is
//! a typed error: never `Error::Internal` (a broken lowering invariant) and
//! never an error only evaluation can raise.
//!
//! Compiling runs under the default limits (`parse_with`), which bound
//! custom-function inlining and constant folding; libFuzzer's `-timeout`
//! catches a parse that does unbounded work. The surface AST has no public
//! printer, so there is no round trip to check.
//!
//! Run: `cargo xtask fuzz seed`, then `cargo fuzz run groq_parse -- -timeout=5`
//! (seeds: the queries of the pinned groq-test-suite).
#![no_main]

use liberty_groq::{Error, GroqVersion, Mode, ParseOptions, parse_with};

libfuzzer_sys::fuzz_target!(|query: &str| {
    for version in [GroqVersion::Legacy, GroqVersion::Modern] {
        for mode in [Mode::Normal, Mode::Delta] {
            let options = ParseOptions {
                mode,
                version,
                ..ParseOptions::default()
            };
            match parse_with(query, &options) {
                Ok(_)
                | Err(
                    Error::Parse { .. }
                    | Error::Validation { .. }
                    | Error::Limit(_)
                    | Error::Unsupported { .. },
                ) => {}
                Err(
                    error @ (Error::Internal { .. } | Error::Source(_) | Error::Runtime { .. }),
                ) => {
                    panic!("{query:?} ({version:?}, {mode:?}): {error:?}")
                }
            }
        }
    }
});
