//! [`ResumeToken`]: an event id a client resumes after (`Last-Event-ID`),
//! `<transactionId>#<documentId>[@<pos>]`.

use std::str::FromStr;

use liberty_core::{DocumentId, TransactionId};

use crate::error::ListenError;

/// The event a resuming client saw last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeToken {
    /// Its transaction.
    pub txn: TransactionId,
    /// Its document.
    pub document: DocumentId,
}

impl FromStr for ResumeToken {
    type Err = ListenError;

    fn from_str(token: &str) -> Result<Self, Self::Err> {
        let (txn, document) = token.rsplit_once('#').ok_or_else(|| {
            ListenError::ResumeToken("no `#` between transaction and document".to_owned())
        })?;
        // A document id never contains `@`: what follows is a position
        // within the event, which a whole-event resume does not need.
        let document = document.split_once('@').map_or(document, |(id, _)| id);
        Ok(Self {
            txn: txn.parse().map_err(|error| {
                ListenError::ResumeToken(format!("invalid transaction id: {error}"))
            })?,
            document: document.parse().map_err(|error| {
                ListenError::ResumeToken(format!("invalid document id: {error}"))
            })?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_transaction_document_and_ignores_position() {
        let token: ResumeToken = "tx1#drafts.a@3".parse().unwrap();
        assert_eq!(token.txn.as_str(), "tx1");
        assert_eq!(token.document.to_string(), "drafts.a");
        assert_eq!(
            "tx1#a".parse::<ResumeToken>().unwrap().document.to_string(),
            "a"
        );
    }

    #[test]
    fn a_transaction_id_may_hold_a_hash() {
        // A client-chosen transaction id may contain `#`; a document id
        // cannot, so the last `#` separates them.
        let token: ResumeToken = "tx#1#drafts.a".parse().unwrap();
        assert_eq!(token.txn.as_str(), "tx#1");
        assert_eq!(token.document.to_string(), "drafts.a");
    }

    #[test]
    fn malformed_resume_token_is_refused() {
        for token in ["", "tx1", "tx1#", "#a", "tx1#a b"] {
            assert!(
                matches!(
                    token.parse::<ResumeToken>(),
                    Err(ListenError::ResumeToken(_))
                ),
                "{token:?}"
            );
        }
    }
}
