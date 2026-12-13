//! `GET /v{v}/users/me/keyvalue/{keys}` and `PUT /v{v}/users/me/keyvalue`: the signed-in user's settings, values
//! passed through exactly as written. Anonymous → 401.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::routing::{MethodRouter, get, put};
use http::request::Parts;
use liberty_store::{KeyValueEntry, SettingEntries};
use liberty_wire::control::keyvalue::KeyValuePair;
use serde_json::value::RawValue;

use crate::admission::RequestBudget;
use crate::admission::store_slot::StoreSlot;
use crate::error::ApiError;
use crate::extract::from_parts_extractor;
use crate::extract::{
    ApiVersion, JsonBody, RequestIdentity, check_count, check_value, distinct_keys, param,
    validation,
};
use crate::state::AppState;

pub(super) fn get_route() -> MethodRouter<Arc<AppState>> {
    get(read)
}

pub(super) fn put_route() -> MethodRouter<Arc<AppState>> {
    put(write)
}

/// The comma-separated `{keys}` segment: distinct valid keys, bounded by
/// the settings limits.
struct Keys(Vec<String>);

impl Keys {
    /// Read from the request's path segments alone (no I/O), so the
    /// extractor's future is ready at once.
    fn from_parts(parts: &Parts) -> Result<Self, ApiError> {
        let keys = param(parts, "keys")?;
        Ok(Self(distinct_keys(keys.split(','))?))
    }
}

from_parts_extractor!(Keys, Self::from_parts);

async fn read(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    _store: StoreSlot,
    identity: RequestIdentity,
    Keys(keys): Keys,
) -> Result<Json<Vec<KeyValuePair>>, ApiError> {
    let user = identity.user()?;
    let entries = state
        .store
        .catalog()
        .keyvalue()
        .get(user.id(), &keys)
        .await?;
    Ok(Json(entries.into_iter().map(pair).collect()))
}

async fn write(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
    identity: RequestIdentity,
    JsonBody(pairs): JsonBody<Vec<KeyValuePair>>,
) -> Result<Json<Vec<KeyValuePair>>, ApiError> {
    let user = identity.user()?;
    // Bounded first (at most `max_keys` pairs), then keys valid; distinct
    // (one value per key) is the store's `SettingEntries` policy.
    check_count(pairs.len())?;
    distinct_keys(pairs.iter().map(|pair| pair.key.as_str()))?;
    let entries = pairs
        .into_iter()
        .map(|KeyValuePair { key, value }| {
            let value = value.unwrap_or_else(json_null);
            check_value(&key, &value)?;
            Ok((key, value))
        })
        .collect::<Result<_, ApiError>>()?;
    let entries = SettingEntries::new(entries).map_err(|error| validation(error.to_string()))?;
    let _store = StoreSlot::take(&budget).await?;
    let stored = state
        .store
        .catalog()
        .keyvalue()
        .put(user.id(), entries)
        .await?;
    Ok(Json(stored.into_iter().map(pair).collect()))
}

fn pair(KeyValueEntry { key, value }: KeyValueEntry) -> KeyValuePair {
    KeyValuePair { key, value }
}

/// A written `null` (serde reads it as `None`): stored as the JSON `null`.
pub(crate) fn json_null() -> Box<RawValue> {
    RawValue::NULL.to_owned()
}
