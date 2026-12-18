//! Normalization: turns a hosted answer into fixture form, and a fixture-form
//! request back into the real one.
//!
//! Two kinds of value are replaced. A [`Secret`] (the token, the org,
//! project, user and session ids, the scratch dataset's random name) becomes
//! its fixed placeholder wherever it appears, as a whole string, inside one,
//! or in an object key. A [`Volatile`] value (a revision, a transaction id, a
//! cursor, a sync tag, another user's id, an uploaded asset's hash) is learnt from the fields that carry it and becomes a
//! placeholder numbered per kind by first appearance within one probe
//! (`<rev:1>`, `<txn:2>`), so a value named again later (as `previousRev`,
//! inside an error message, in a later request) keeps its number; a value a
//! request chose stays as sent. Object keys are sorted, and values learnt in
//! that order, since the hosted API varies it; a transaction id that is also a
//! `_rev` is a `<txn:n>`. A query's `ms` becomes `<ms>`, timestamps `<time>`.
//! Re-recording a probe whose behaviour did not change therefore gives an
//! identical file.

use serde_json::{Map, Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

pub(crate) use super::placeholder::Secret;
pub(super) use super::placeholder::Volatile;

/// The field of a query answer that holds its server time in milliseconds.
const TIMING_KEY: &str = "ms";

/// The per-probe replacement table.
pub(crate) struct Normalizer {
    secrets: Vec<(Secret, String)>,
    /// Real value and its placeholder, in order of first appearance.
    volatile: Vec<(String, String)>,
    /// Strings a request of the probe chose (a `transactionId` it sent): an
    /// answer that echoes one shows it as sent, never as a placeholder.
    chosen: Vec<String>,
}

impl Normalizer {
    pub(crate) fn new(mut secrets: Vec<(Secret, String)>) -> Self {
        // Longest first, so a value that contains another is replaced whole.
        secrets.sort_by_key(|(_, value)| std::cmp::Reverse(value.len()));
        Self {
            secrets,
            volatile: Vec::new(),
            chosen: Vec::new(),
        }
    }

    /// Records the strings of a rendered request body as chosen.
    pub(crate) fn keep_request(&mut self, body: &Value) {
        match body {
            Value::String(text) => self.chosen.push(text.clone()),
            Value::Array(items) => items.iter().for_each(|item| self.keep_request(item)),
            Value::Object(fields) => fields.values().for_each(|item| self.keep_request(item)),
            _ => {}
        }
    }

    /// `value` in fixture form; learns the volatile values it carries.
    pub(crate) fn normalize(&mut self, value: Value) -> Value {
        self.learn(&value);
        self.rewrite(value)
    }

    /// Text in fixture form (a body that is not JSON).
    pub(crate) fn normalize_text(&self, text: &str) -> String {
        if is_timestamp(text) {
            return "<time>".to_owned();
        }
        let mut out = text.to_owned();
        // Longest first, so a value that contains another is replaced whole.
        let mut volatile: Vec<&(String, String)> = self.volatile.iter().collect();
        volatile.sort_by_key(|(real, _)| std::cmp::Reverse(real.len()));
        for (real, placeholder) in volatile {
            out = out.replace(real.as_str(), placeholder);
        }
        self.scrub(&out)
    }

    /// `text` with only its secrets and the other users' ids learnt so far
    /// replaced: the form of a kept archive (`Cli::keeps`), whose revisions
    /// and timestamps are the subject.
    pub(crate) fn scrub(&self, text: &str) -> String {
        let user = format!("<{}:", Volatile::User.prefix());
        let mut out = text.to_owned();
        for (real, placeholder) in &self.volatile {
            if placeholder.starts_with(&user) {
                out = out.replace(real.as_str(), placeholder);
            }
        }
        for (secret, real) in &self.secrets {
            out = out.replace(real.as_str(), secret.placeholder());
        }
        out
    }

    /// Learns `real`, a value of `kind` a step bound from its answer
    /// (`Binding`), so later steps can name it by placeholder.
    pub(super) fn bind(&mut self, kind: Volatile, real: &str) {
        self.remember(kind, real);
    }

    /// The real text of a fixture-form `template`; an error when it names a
    /// volatile placeholder no earlier answer of the probe carried.
    pub(crate) fn render(&self, template: &str) -> anyhow::Result<String> {
        let mut out = template.to_owned();
        for (secret, real) in &self.secrets {
            out = out.replace(secret.placeholder(), real);
        }
        for (real, placeholder) in &self.volatile {
            out = out.replace(placeholder.as_str(), real);
        }
        for kind in Volatile::ALL {
            let open = format!("<{}:", kind.prefix());
            if let Some(at) = out.find(&open) {
                let end = out[at..].find('>').map_or(out.len(), |end| at + end + 1);
                anyhow::bail!(
                    "{} names {}, but no earlier answer of this probe carried it; \
                     reorder the probe's steps",
                    template,
                    &out[at..end]
                );
            }
        }
        Ok(out)
    }

    /// [`Self::render`] applied to every string of a JSON body.
    pub(crate) fn render_value(&self, value: &Value) -> anyhow::Result<Value> {
        Ok(match value {
            Value::String(text) => Value::String(self.render(text)?),
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|item| self.render_value(item))
                    .collect::<anyhow::Result<_>>()?,
            ),
            Value::Object(fields) => Value::Object(
                fields
                    .iter()
                    .map(|(key, item)| Ok((self.render(key)?, self.render_value(item)?)))
                    .collect::<anyhow::Result<Map<String, Value>>>()?,
            ),
            other => other.clone(),
        })
    }

    /// An error when `text` (a whole fixture) still holds a secret: the last
    /// guard before a file is written.
    pub(crate) fn refuse_leaks(&self, text: &str) -> anyhow::Result<()> {
        for (secret, real) in &self.secrets {
            anyhow::ensure!(
                !text.contains(real.as_str()),
                "the fixture still holds the {}; nothing was written",
                secret.kind()
            );
        }
        Ok(())
    }

    /// [`Self::refuse_leaks`] over bytes (a kept file that is not text, which
    /// cannot be scrubbed). Lossy decoding keeps every ASCII run as it is,
    /// and every secret is ASCII, so none can hide in an invalid sequence.
    pub(crate) fn refuse_leaks_in(&self, bytes: &[u8]) -> anyhow::Result<()> {
        self.refuse_leaks(&String::from_utf8_lossy(bytes))
    }

    /// Learns the volatile values of `value`, walking its keys in sorted
    /// order (the hosted API varies it). A transaction id is also the new
    /// `_rev` of what it wrote, so it is named as the transaction whichever
    /// key comes first.
    fn learn(&mut self, value: &Value) {
        let mut found = Vec::new();
        carried(value, &mut found);
        found.sort_by_key(|(kind, _)| *kind != Volatile::Txn);
        for (kind, real) in found {
            self.remember(kind, real);
        }
    }

    fn remember(&mut self, kind: Volatile, real: &str) {
        if self.chosen.iter().any(|chosen| chosen == real)
            || self.secrets.iter().any(|(_, secret)| secret == real)
            || self.volatile.iter().any(|(known, _)| known == real)
        {
            return;
        }
        let open = format!("<{}:", kind.prefix());
        let number = 1 + self
            .volatile
            .iter()
            .filter(|(_, placeholder)| placeholder.starts_with(&open))
            .count();
        let placeholder = format!("{open}{number}>");
        self.volatile.push((real.to_owned(), placeholder));
    }

    fn rewrite(&self, value: Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.normalize_text(&text)),
            Value::Array(items) => {
                Value::Array(items.into_iter().map(|item| self.rewrite(item)).collect())
            }
            Value::Object(fields) => {
                // Sorted: the hosted API varies the key order of one body.
                let mut fields: Vec<(String, Value)> = fields
                    .into_iter()
                    .map(|(key, item)| match item {
                        Value::Number(_) if key == TIMING_KEY => (key, json!("<ms>")),
                        item => (self.normalize_text(&key), self.rewrite(item)),
                    })
                    .collect();
                fields.sort_by(|(a, _), (b, _)| a.cmp(b));
                Value::Object(fields.into_iter().collect())
            }
            other => other,
        }
    }
}

/// The volatile values `value` carries, with their kinds, in sorted key order.
fn carried<'v>(value: &'v Value, found: &mut Vec<(Volatile, &'v str)>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| carried(item, found)),
        Value::Object(fields) => {
            let mut fields: Vec<(&String, &Value)> = fields.iter().collect();
            fields.sort_by_key(|(key, _)| *key);
            for (key, item) in fields {
                match (Volatile::of_key(key), item) {
                    (Some(kind), Value::String(real)) if !real.is_empty() => {
                        found.push((kind, real));
                    }
                    (Some(kind), Value::Array(items)) => {
                        found.extend(
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .map(|real| (kind, real)),
                        );
                    }
                    _ => carried(item, found),
                }
            }
        }
        _ => {}
    }
}

fn is_timestamp(text: &str) -> bool {
    OffsetDateTime::parse(text, &Rfc3339).is_ok()
}
