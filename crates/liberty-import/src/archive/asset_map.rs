//! Streaming `assets.json` parser over a `serde::de::Visitor` (`MapAccess`).
//!
//! Reads one `<image|file>-<sha1>` key and its JSON object value at a time
//! directly from the underlying reader without materializing the full map:
//! `O(file_bytes)` time, `O(single entry)` memory.
//!
//! Security caps:
//! - Each entry's raw JSON bytes are capped to `max_document_bytes`.
//! - Each map key is capped to [`MAX_ASSET_MAP_KEY_BYTES`] (64 bytes) before
//!   any `String` allocation, parsing directly from `&str` into [`AssetFieldKey`].
//! - JSON nesting is bounded by [`liberty_value::MAX_DEPTH`].
//! - JSON-escaped NUL characters (`\u0000`) inside any key or string value are
//!   refused with the offending entry key preserved.

use std::cell::Cell;
use std::fmt;
use std::io::{self, BufReader, Read};
use std::ops::ControlFlow;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use liberty_assets::ExportedAssetFields;
use liberty_store::AssetFieldKey;
use liberty_value::{NulCharacter, Value};
use serde::de::{DeserializeSeed, Deserializer as _, MapAccess, Visitor};

use super::limits::{RatioGuard, SizeGuard};
use crate::{Error, Result};

/// Maximum length of an `assets.json` key (`image-<40-hex>` is 46 bytes;
/// `file-<40-hex>` is 45 bytes), enforced before allocating any `String`.
const MAX_ASSET_MAP_KEY_BYTES: usize = 64;

/// Tracks bytes consumed by the current single `assets.json` entry.
#[derive(Clone)]
struct EntryBudget {
    bytes: Rc<Cell<u64>>,
    limit: u64,
    exceeded: Rc<Cell<Option<u64>>>,
}

impl EntryBudget {
    fn new(limit: u64) -> Self {
        Self {
            bytes: Rc::new(Cell::new(0)),
            limit,
            exceeded: Rc::new(Cell::new(None)),
        }
    }

    fn reset(&self) {
        self.bytes.set(0);
    }

    fn take_error(&self, entry: Option<&str>) -> Option<Error> {
        self.exceeded.get().map(|size| Error::EntryTooLarge {
            name: match entry {
                Some(key) => format!("assets.json[{key}]"),
                None => "assets.json entry".to_owned(),
            },
            size,
            limit: self.limit,
        })
    }
}

/// Wraps a `BufReader<R>` so `serde_json`'s byte-wise `IoRead` is charged
/// byte-exactly against the current single `assets.json` entry's budget.
struct EntryBudgetReader<R> {
    inner: BufReader<R>,
    budget: EntryBudget,
}

impl<R: Read> Read for EntryBudgetReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.budget.exceeded.get().is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "assets.json entry exceeded byte limit",
            ));
        }
        let n = self.inner.read(buf)?;
        let total = self.budget.bytes.get().saturating_add(n as u64);
        self.budget.bytes.set(total);
        if total > self.budget.limit {
            self.budget.exceeded.set(Some(total));
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "assets.json entry exceeded byte limit",
            ));
        }
        Ok(n)
    }
}

/// Streams every `<image|file>-<sha1> -> object` entry of `assets.json` from
/// `reader` into `emit`. `O(file_bytes)` time, `O(single entry)` memory.
pub(super) fn stream_assets_json<R, F>(
    reader: R,
    max_entry_doc_bytes: u64,
    ratio: Option<&RatioGuard>,
    size: Option<&SizeGuard>,
    cancel: &Arc<AtomicBool>,
    emit: F,
) -> Result<ControlFlow<()>>
where
    R: Read,
    F: FnMut(AssetFieldKey, ExportedAssetFields, u64) -> Result<ControlFlow<()>>,
{
    let budget = EntryBudget::new(max_entry_doc_bytes);
    let budgeted = EntryBudgetReader {
        inner: BufReader::new(reader),
        budget: budget.clone(),
    };
    let mut deserializer = serde_json::Deserializer::from_reader(budgeted);
    let mut abort: Option<Abort> = None;
    let mut current_key: Option<String> = None;
    let outcome = deserializer
        .deserialize_map(AssetMapVisitor {
            budget: budget.clone(),
            emit,
            abort: &mut abort,
            current_key: &mut current_key,
        })
        .and_then(|()| deserializer.end());

    if let Some(reason) = abort {
        return match reason {
            Abort::Stop => Ok(ControlFlow::Break(())),
            Abort::Error(err) => Err(err),
        };
    }
    if cancel.load(Ordering::Acquire) {
        return Ok(ControlFlow::Break(()));
    }
    if let Err(err) = outcome {
        if let Some(ratio_err) = ratio.and_then(RatioGuard::take_error) {
            return Err(ratio_err);
        }
        if let Some(size_err) = size.and_then(SizeGuard::take_error) {
            return Err(size_err);
        }
        if let Some(budget_err) = budget.take_error(current_key.as_deref()) {
            return Err(budget_err);
        }
        return Err(Error::InvalidAssetsJson {
            entry: current_key,
            message: err.to_string(),
        });
    }
    Ok(ControlFlow::Continue(()))
}

enum Abort {
    Stop,
    Error(Error),
}

struct AssetKeySeed<'a> {
    abort: &'a mut Option<Abort>,
}

impl<'de> DeserializeSeed<'de> for AssetKeySeed<'_> {
    type Value = AssetFieldKey;

    fn deserialize<D: serde::de::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> std::result::Result<Self::Value, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl Visitor<'_> for AssetKeySeed<'_> {
    type Value = AssetFieldKey;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an `assets.json` key of the form `<image|file>-<sha1>`")
    }

    fn visit_str<E: serde::de::Error>(self, text: &str) -> std::result::Result<AssetFieldKey, E> {
        if text.len() > MAX_ASSET_MAP_KEY_BYTES {
            let preview: String = text.chars().take(MAX_ASSET_MAP_KEY_BYTES).collect();
            *self.abort = Some(Abort::Error(Error::InvalidAssetsJson {
                entry: Some(preview),
                message: format!(
                    "assets.json key is {} bytes, exceeding limit of {MAX_ASSET_MAP_KEY_BYTES} bytes",
                    text.len()
                ),
            }));
            return Err(E::custom("assets.json key exceeds maximum length"));
        }
        text.parse::<AssetFieldKey>().map_err(|err| {
            *self.abort = Some(Abort::Error(Error::InvalidAssetsJson {
                entry: Some(text.to_owned()),
                message: err.to_string(),
            }));
            E::custom("invalid assets.json key")
        })
    }
}

struct AssetMapVisitor<'a, F> {
    budget: EntryBudget,
    emit: F,
    abort: &'a mut Option<Abort>,
    current_key: &'a mut Option<String>,
}

impl<'de, F> Visitor<'de> for AssetMapVisitor<'_, F>
where
    F: FnMut(AssetFieldKey, ExportedAssetFields, u64) -> Result<ControlFlow<()>>,
{
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON object mapping `<image|file>-<sha1>` keys to asset field objects")
    }

    fn visit_map<A>(mut self, mut map: A) -> std::result::Result<(), A::Error>
    where
        A: MapAccess<'de>,
    {
        loop {
            self.budget.reset();
            *self.current_key = None;
            let Some(key) = map.next_key_seed(AssetKeySeed { abort: self.abort })? else {
                break;
            };
            let key_text = key.to_string();
            *self.current_key = Some(key_text.clone());
            let value: Value = map.next_value()?;
            let Value::Object(object) = &value else {
                *self.abort = Some(Abort::Error(Error::InvalidAssetsJson {
                    entry: Some(key_text),
                    message: "expected a JSON object for asset metadata entry".to_owned(),
                }));
                return Err(serde::de::Error::custom("non-object assets.json value"));
            };
            if let Err(NulCharacter) = value.check_no_nul() {
                *self.abort = Some(Abort::Error(Error::InvalidAssetsJson {
                    entry: Some(key_text),
                    message: "assets.json entry contains a NUL character (U+0000)".to_owned(),
                }));
                return Err(serde::de::Error::custom("NUL character in assets.json"));
            }
            let bytes = self.budget.bytes.get();
            match (self.emit)(key, ExportedAssetFields::from_object(object), bytes) {
                Ok(ControlFlow::Continue(())) => {}
                Ok(ControlFlow::Break(())) => {
                    *self.abort = Some(Abort::Stop);
                    return Err(serde::de::Error::custom("consumer stopped"));
                }
                Err(err) => {
                    *self.abort = Some(Abort::Error(err));
                    return Err(serde::de::Error::custom("sink error"));
                }
            }
        }
        Ok(())
    }
}
