//! A hook's custom headers as sealed (`webhooks.headers_sealed`): the
//! entries as sent, each `name: value\n`. A valid name holds only
//! `[A-Za-z0-9-]` and a valid value no control character, so the
//! separators cannot occur inside an entry; [`HeaderBlock::new`] accepts
//! only entries [`CustomHeaders`] accepts. Names keep the spelling they
//! were sent with, which the webhooks API answers. The bytes are wiped on
//! drop and never print.

use std::fmt;

use liberty_wire::manage::hooks::HookHeaders;
use zeroize::Zeroizing;

use super::headers::{CustomHeaders, HeaderError};
use crate::secrets::{Plaintext, PlaintextBytes, opened_text};

const SEPARATOR: &str = ": ";
const END: char = '\n';

/// Valid custom headers, encoded for sealing.
pub struct HeaderBlock(Zeroizing<String>);

impl HeaderBlock {
    /// The block of `sent`, refused as [`CustomHeaders`] refuses it.
    pub fn new(sent: &HookHeaders) -> Result<Self, HeaderError> {
        CustomHeaders::try_from(sent)?;
        let mut text = Zeroizing::new(String::new());
        for (name, value) in &sent.0 {
            text.push_str(name);
            text.push_str(SEPARATOR);
            text.push_str(value);
            text.push(END);
        }
        Ok(Self(text))
    }

    /// The entries, as sent.
    pub fn entries(&self) -> HookHeaders {
        owned(&self.0)
    }

    /// The headers to send, their values never copied outside zeroizing
    /// buffers (`headers`).
    pub(crate) fn headers(&self) -> Result<CustomHeaders, HeaderError> {
        CustomHeaders::from_entries(entries(&self.0))
    }

    /// Whether it holds no header.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The `(name, value)` pairs of a block's text; an entry that is not
/// `name: value` is left out (a block [`HeaderBlock::new`] built has none).
fn entries(text: &str) -> impl Iterator<Item = (&str, &str)> + Clone {
    text.split_terminator(END)
        .filter_map(|entry| entry.split_once(SEPARATOR))
}

/// The entries of `text`, owned.
fn owned(text: &str) -> HookHeaders {
    HookHeaders(
        entries(text)
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect(),
    )
}

impl Plaintext for HeaderBlock {}

impl PlaintextBytes for HeaderBlock {
    fn expose(&self) -> &[u8] {
        self.0.as_bytes()
    }

    /// Opened bytes are a block when they are UTF-8 ([`opened_text`]) and
    /// decode back into headers [`CustomHeaders`] accepts, entry for entry.
    fn from_opened(mut bytes: Zeroizing<Vec<u8>>) -> Option<Self> {
        let text = opened_text(&mut bytes)?;
        let whole = entries(&text).count() == text.split_terminator(END).count();
        (whole && CustomHeaders::from_entries(entries(&text)).is_ok()).then(|| Self(text))
    }
}

/// Names only.
impl fmt::Debug for HeaderBlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(entries(&self.0).map(|(name, _)| name))
            .finish()
    }
}
