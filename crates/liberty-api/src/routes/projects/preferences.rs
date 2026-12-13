//! The `@sanity/sdk` preferences API on a project (Studio's per-user
//! settings: pane layout, sort order, recent searches, time zones):
//! `GET …/users/me/preferences?keys=…` answers every requested key,
//! `PUT|DELETE …/preferences/{key}` set or reset one (`PUT` echoes the
//! stored `value` too: [`StoredPreference`]), `PATCH …/preferences`
//! changes list-valued keys. Stored per user and project;
//! anonymous → 401; unknown project → 404 `SIO-404-PNF`.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::routing::{MethodRouter, get, put};
use http::Uri;
use http::request::Parts;
use liberty_store::{KeyValueEntry, PreferenceOwner, SettingEntries, StoredPreferences};
use liberty_wire::control::preference::{
    ListChange, ListChanges, ListItem, Preference, PreferenceList, SetPreference, StoredPreference,
};

use super::preference_list;
use crate::admission::RequestBudget;
use crate::admission::store_slot::StoreSlot;
use crate::error::ApiError;
use crate::extract::from_parts_extractor;
use crate::extract::{
    ApiVersion, JsonBody, ProjectCaller, check_count, check_key, check_value, distinct_keys, param,
    validation,
};
use crate::state::AppState;

pub(super) fn collection_route() -> MethodRouter<Arc<AppState>> {
    get(read).patch(change_lists)
}

pub(super) fn key_route() -> MethodRouter<Arc<AppState>> {
    put(set).delete(reset)
}

/// The signed-in caller in a project. Each store call reports a missing
/// project itself (`ProjectNotFound` → 404 `SIO-404-PNF`), so no extra
/// lookup runs.
struct Owner {
    user: String,
    caller: ProjectCaller,
}

impl Owner {
    fn of(caller: ProjectCaller) -> Result<Self, ApiError> {
        let user = caller.identity.user()?.id().to_owned();
        Ok(Self { user, caller })
    }

    fn key(&self) -> PreferenceOwner<'_> {
        PreferenceOwner {
            user: &self.user,
            project: &self.caller.project,
        }
    }
}

/// The `{key}` segment.
struct Key(String);

impl Key {
    /// Read from the request's path segments alone (no I/O), so the
    /// extractor's future is ready at once.
    fn from_parts(parts: &Parts) -> Result<Self, ApiError> {
        let key = param(parts, "key")?;
        check_key(&key)?;
        Ok(Self(key))
    }
}

from_parts_extractor!(Key, Self::from_parts);

async fn read(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    _store: StoreSlot,
    caller: ProjectCaller,
    uri: Uri,
) -> Result<Json<PreferenceList>, ApiError> {
    let keys = requested_keys(&uri)?;
    let owner = Owner::of(caller)?;
    let entries = state
        .store
        .catalog()
        .preferences()
        .get(owner.key(), &keys)
        .await?;
    Ok(Json(PreferenceList {
        data: entries
            .into_iter()
            .map(|KeyValueEntry { key, value }| Preference::of_stored(key, value))
            .collect(),
    }))
}

async fn set(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
    caller: ProjectCaller,
    Key(key): Key,
    JsonBody(SetPreference { value }): JsonBody<SetPreference>,
) -> Result<Json<StoredPreference>, ApiError> {
    check_value(&key, &value)?;
    let owner = Owner::of(caller)?;
    let entries = SettingEntries::one(key, value);
    let _store = StoreSlot::take(&budget).await?;
    state
        .store
        .catalog()
        .preferences()
        .put(owner.key(), &entries)
        .await?;
    // The echo: the one entry written, moved out (no copy).
    let [(key, value)] = <[_; 1]>::try_from(entries.into_vec()).map_err(|held: Vec<_>| {
        ApiError::internal(format!("a one-entry write held {} entries", held.len()))
    })?;
    Ok(Json(StoredPreference { key, value }))
}

async fn reset(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    _store: StoreSlot,
    caller: ProjectCaller,
    Key(key): Key,
) -> Result<Json<Preference>, ApiError> {
    let owner = Owner::of(caller)?;
    state
        .store
        .catalog()
        .preferences()
        .reset(owner.key(), &key)
        .await?;
    Ok(Json(Preference::of_stored(key, None)))
}

async fn change_lists(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
    caller: ProjectCaller,
    JsonBody(ListChanges { data: changes }): JsonBody<ListChanges>,
) -> Result<Json<PreferenceList>, ApiError> {
    // Bounded like the keys (at most `max_keys` changes); the distinct
    // keys are found in O(n log n).
    check_count(changes.len())?;
    let keys = distinct_keys(changes.iter().map(|change| change.key.as_str()))?;
    let owner = Owner::of(caller)?;
    let _store = StoreSlot::take(&budget).await?;
    let written = state
        .store
        .catalog()
        .preferences()
        .update(owner.key(), &keys, |stored| changed(stored, &changes))
        .await??;
    // One preference per change, each with its key's value after all of
    // them (what the SDK reads).
    let data = changes
        .iter()
        .filter_map(|change| {
            // `written` is in key order (`changed`).
            let written = written.as_slice();
            written
                .binary_search_by(|(key, _)| key.as_str().cmp(&change.key))
                .ok()
                .map(|at| &written[at])
        })
        .map(|(key, value)| Preference::of_stored(key.clone(), Some(value.clone())))
        .collect();
    Ok(Json(PreferenceList { data }))
}

/// The new value of every changed key, in key order.
fn changed(stored: StoredPreferences, changes: &[ListChange]) -> Result<SettingEntries, ApiError> {
    let mut lists = BTreeMap::new();
    for (key, value) in stored {
        let items = match value {
            Some(raw) => serde_json::from_str::<Vec<ListItem>>(raw.get()).map_err(|error| {
                validation(format!(
                    "\"{key}\" does not hold a list of {{ref, data}} items: {error}"
                ))
            })?,
            // Every list key's default is the empty list.
            None => Vec::new(),
        };
        lists.insert(key, items);
    }
    for change in changes {
        let items = lists.get_mut(&change.key).ok_or_else(|| {
            ApiError::internal(format!("the store returned no entry for {:?}", change.key))
        })?;
        *items = preference_list::apply(std::mem::take(items), change)
            .map_err(|error| validation(error.to_string()))?;
    }
    lists
        .into_iter()
        .map(|(key, items)| {
            let value = serde_json::value::to_raw_value(&items)
                .map_err(|error| ApiError::internal(format!("encoding {key:?}: {error}")))?;
            check_value(&key, &value)?;
            Ok((key, value))
        })
        .collect::<Result<_, ApiError>>()
        .and_then(|entries| {
            // Keys of a map: distinct by construction.
            SettingEntries::new(entries).map_err(|error| ApiError::internal(error.to_string()))
        })
}

/// The `keys` query parameters (repeated, as `@sanity/client` sends an
/// array).
fn requested_keys(uri: &Uri) -> Result<Vec<String>, ApiError> {
    // No query string means no keys (rejected below).
    let keys = uri
        .query()
        .into_iter()
        .flat_map(|query| form_urlencoded::parse(query.as_bytes()))
        .filter(|(name, _)| name == "keys")
        .map(|(_, key)| key);
    distinct_keys(keys)
}
