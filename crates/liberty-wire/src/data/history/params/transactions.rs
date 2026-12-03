//! `GET /v{v}/data/history/{dataset}/transactions[/{ids}]` URL parameters.

use std::num::NonZeroU64;

use liberty_core::{Timestamp, TransactionId};

use crate::data::param::ParamError;
use crate::data::param::scalar::{Bare, UnknownNames, choice, flag, once, typed};

/// The parsed URL parameters of a transactions request.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one field per documented wire flag (wire-protocol.md §7.2)"
)]
pub struct TransactionsParams {
    /// `excludeContent=true`; the endpoint refuses (403) anything else.
    pub exclude_content: bool,
    /// `excludeMutations=true` (default false, OQ-12).
    pub exclude_mutations: bool,
    /// `includeIdentifiedDocumentsOnly=true`.
    pub identified_only: bool,
    /// `reverse=true`: newest first.
    pub reverse: bool,
    /// `limit`: at most this many transactions (none: all).
    pub limit: Option<NonZeroU64>,
    /// `fromTime`: committed at or after.
    pub from_time: Option<Timestamp>,
    /// `toTime`: committed at or before.
    pub to_time: Option<Timestamp>,
    /// `fromTransaction` (a transaction or revision id, inclusive); `""`
    /// is "from the start of the log", as Studio sends it.
    pub from_transaction: Option<TransactionId>,
    /// `toTransaction` (inclusive); `""` is "to the end".
    pub to_transaction: Option<TransactionId>,
    /// `authors`: comma-separated user ids (`""`: any).
    pub authors: Option<Vec<String>>,
    /// `tag` (at most once).
    pub tag: Option<String>,
}

/// The effect formats the log is read in.
const EFFECT_FORMATS: &[&str] = &["mendoza"];

impl TransactionsParams {
    /// Parses the URL query string's `(name, value)` pairs, in order.
    /// Value errors are reported first, in request order; then every
    /// unknown name at once.
    pub fn parse(pairs: &[(String, String)]) -> Result<Self, ParamError> {
        let mut parsed = Self::default();
        let mut flags: [Option<bool>; 4] = [None; 4];
        let mut effect_format = None;
        let mut unknown = UnknownNames::default();
        for (name, value) in pairs {
            match name.as_str() {
                "excludeContent" => set_flag(&mut flags[0], "excludeContent", value)?,
                "excludeMutations" => set_flag(&mut flags[1], "excludeMutations", value)?,
                "includeIdentifiedDocumentsOnly" => {
                    set_flag(&mut flags[2], "includeIdentifiedDocumentsOnly", value)?;
                }
                "reverse" => set_flag(&mut flags[3], "reverse", value)?,
                "effectFormat" => {
                    let format = choice("effectFormat", value, EFFECT_FORMATS)?;
                    once(&mut effect_format, "effectFormat", format)?;
                }
                "limit" => once(&mut parsed.limit, "limit", typed("limit", value)?)?,
                "fromTime" => once(&mut parsed.from_time, "fromTime", typed("fromTime", value)?)?,
                "toTime" => once(&mut parsed.to_time, "toTime", typed("toTime", value)?)?,
                "fromTransaction" => {
                    once_unless_empty(&mut parsed.from_transaction, "fromTransaction", value)?;
                }
                "toTransaction" => {
                    once_unless_empty(&mut parsed.to_transaction, "toTransaction", value)?;
                }
                "authors" => once(&mut parsed.authors, "authors", authors(value))?,
                "tag" => once(&mut parsed.tag, "tag", value.clone())?,
                _ => unknown.push(name),
            }
        }
        unknown.refuse()?;
        let [exclude_content, exclude_mutations, identified_only, reverse] =
            flags.map(|flag| flag == Some(true));
        parsed.exclude_content = exclude_content;
        parsed.exclude_mutations = exclude_mutations;
        parsed.identified_only = identified_only;
        parsed.reverse = reverse;
        parsed.authors = parsed.authors.filter(|authors| !authors.is_empty());
        Ok(parsed)
    }
}

fn set_flag(slot: &mut Option<bool>, name: &'static str, value: &str) -> Result<(), ParamError> {
    once(slot, name, flag(name, value, Bare::Refused)?)
}

/// A transaction id parameter; `""` (sent once) means "no bound".
fn once_unless_empty(
    slot: &mut Option<TransactionId>,
    name: &'static str,
    value: &str,
) -> Result<(), ParamError> {
    if value.is_empty() {
        return Ok(());
    }
    once(slot, name, typed(name, value)?)
}

fn authors(value: &str) -> Vec<String> {
    value
        .split(',')
        .filter(|author| !author.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(list: &[(&str, &str)]) -> Result<TransactionsParams, ParamError> {
        let pairs: Vec<_> = list
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        TransactionsParams::parse(&pairs)
    }

    /// What Studio's timeline sends (getDocumentTransactions.ts).
    #[test]
    fn parses_what_studio_sends() {
        let parsed = parse(&[
            ("tag", "sanity.studio.documents.history"),
            ("excludeContent", "true"),
            ("limit", "50"),
            ("includeIdentifiedDocumentsOnly", "true"),
            ("effectFormat", "mendoza"),
            ("fromTransaction", ""),
        ])
        .unwrap();
        assert!(parsed.exclude_content && parsed.identified_only);
        assert!(!parsed.exclude_mutations && !parsed.reverse);
        assert_eq!(parsed.limit, NonZeroU64::new(50));
        assert_eq!(parsed.from_transaction, None, "empty is from the start");
    }

    #[test]
    fn bounds_times_and_authors_are_typed() {
        let parsed = parse(&[
            ("fromTransaction", "tx1"),
            ("toTransaction", "tx9"),
            ("fromTime", "2026-12-02T10:00:00Z"),
            ("authors", "u1,u2"),
            ("reverse", "true"),
        ])
        .unwrap();
        assert_eq!(parsed.from_transaction.unwrap().as_str(), "tx1");
        assert_eq!(parsed.to_transaction.unwrap().as_str(), "tx9");
        assert!(parsed.from_time.is_some() && parsed.reverse);
        assert_eq!(parsed.authors.unwrap(), ["u1", "u2"]);
        assert!(matches!(
            parse(&[("limit", "0")]),
            Err(ParamError::Invalid { name: "limit", .. })
        ));
        assert!(matches!(
            parse(&[("effectFormat", "json")]),
            Err(ParamError::InvalidChoice { .. })
        ));
        assert_eq!(
            parse(&[("perspective", "raw")]),
            Err(ParamError::Unknown(vec!["perspective".into()]))
        );
    }
}
