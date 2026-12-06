//! A changed document's bodies before and after its transaction. Each is
//! held as the stored value (to roll a document cache forward), as its
//! JSON text (a listener event's `result`/`previous`, written once) and as
//! GROQ's value (for listener filters, webhook rules and read grants), all
//! made once per body however many consumers read it.

use std::sync::Arc;

use bytes::Bytes;
use liberty_value::Value;

/// One document body.
#[derive(Debug)]
pub struct Body {
    /// The stored value.
    pub value: Value,
    /// Its JSON text.
    pub json: Bytes,
    /// Its GROQ value.
    pub groq: liberty_groq::Value,
}

impl Body {
    /// `value` with its text and GROQ form: O(size), through the one
    /// conversion of a stored document to GROQ (`liberty_groq`
    /// `value/stored.rs`; plan A7 removes it).
    pub fn new(value: Value) -> Result<Arc<Self>, serde_json::Error> {
        let json = value.to_json_string();
        let groq = liberty_groq::Value::from(&value);
        Ok(Arc::new(Self {
            value,
            json: Bytes::from(json),
            groq,
        }))
    }

    /// What it costs in a document cache: its text, its two values (about
    /// the text each) and a fixed overhead.
    pub fn weight(&self) -> u64 {
        3 * self.json.len() as u64 + 256
    }
}

/// The document before and after; `None` where it did not exist.
#[derive(Debug, Clone)]
pub struct Bodies {
    /// Before the transaction (`None`: created).
    pub before: Option<Arc<Body>>,
    /// After the transaction (`None`: deleted).
    pub after: Option<Arc<Body>>,
}
