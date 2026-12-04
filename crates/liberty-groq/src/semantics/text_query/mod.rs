//! `text::query()`: Sanity's search syntax (words, phrases, wildcards,
//! negation) on the right of `match`, parsed once (`query`) and tested
//! against a subject's strings (`search`, with `phrase` matching).

mod phrase;
mod query;
mod search;

pub(crate) use query::TextQuery;
