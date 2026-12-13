//! What a user does in an `author` form ([`Edit`]) and the patches
//! Studio's form sends for it ([`patches`]): one patch per form patch,
//! `setIfMissing` of a container before writing inside it, keyed array
//! items addressed by `_key`.

use liberty_value::Value;
use serde_json::json;

/// One edit in an `author` form.
#[derive(Debug, Clone)]
pub(super) enum Edit {
    /// Types into `name` (a string field).
    Name(String),
    /// Sets or clears `role`.
    Role(Option<String>),
    /// Types into `address.city` (a nested object).
    City(String),
    /// Changes the `count` number by this much.
    Count(i64),
    /// Appends a tag to the keyed array `tags` (its `_key` is the session's).
    AddTag(String),
    /// Appends a tag without `_key`, as an API client may (Studio always
    /// sends one); it stays key-less (`autoGenerateArrayKeys` is off).
    AddTagWithoutKey(String),
    /// Removes the tag at this index (modulo the tags the client sees).
    RemoveTag(usize),
    /// Renames the tag at this index (modulo the tags the client sees).
    RenameTag(usize, String),
    /// Points `bestFriend` at `author-<n>`, or clears it.
    Friend(Option<u8>),
}

/// The patches (operations only; the caller names the document) Studio
/// sends for `edit`, given the client's copy `view` of the draft (or the
/// published document a draft is about to be created from); a new array
/// item gets `_key` `key`.
pub(super) fn patches(edit: &Edit, view: Option<&Value>, key: &str) -> Vec<serde_json::Value> {
    match edit {
        Edit::Name(name) => vec![json!({"set": {"name": name}})],
        Edit::Role(Some(role)) => vec![json!({"set": {"role": role}})],
        Edit::Role(None) => vec![json!({"unset": ["role"]})],
        Edit::City(city) => vec![
            json!({"setIfMissing": {"address": {"_type": "address"}}}),
            json!({"set": {"address.city": city}}),
        ],
        Edit::Count(by) => vec![
            json!({"setIfMissing": {"count": 0}}),
            json!({"inc": {"count": by}}),
        ],
        Edit::AddTag(label) => vec![
            json!({"setIfMissing": {"tags": []}}),
            json!({"insert": {"after": "tags[-1]",
                "items": [{"_key": key, "_type": "tag", "label": label}]}}),
        ],
        Edit::AddTagWithoutKey(label) => vec![
            json!({"setIfMissing": {"tags": []}}),
            json!({"insert": {"after": "tags[-1]", "items": [{"_type": "tag", "label": label}]}}),
        ],
        Edit::RemoveTag(index) => match tag_key(view, *index) {
            Some(key) => vec![json!({"unset": [format!("tags[_key==\"{key}\"]")]})],
            None => vec![json!({"unset": ["tags"]})],
        },
        Edit::RenameTag(index, label) => match tag_key(view, *index) {
            Some(key) => vec![json!({"set": {format!("tags[_key==\"{key}\"].label"): label}})],
            None => vec![json!({"setIfMissing": {"tags": []}})],
        },
        Edit::Friend(Some(n)) => vec![json!({"set": {"bestFriend":
            {"_type": "reference", "_ref": format!("author-{n}"), "_weak": false}}})],
        Edit::Friend(None) => vec![json!({"unset": ["bestFriend"]})],
    }
}

/// The `_key` of the tag at `index` (modulo their number) in `view`.
fn tag_key(view: Option<&Value>, index: usize) -> Option<String> {
    let tags = view?.get("tags")?.as_array()?;
    let count = tags.len();
    let tag = tags.iter().nth(index.checked_rem(count)?)?;
    tag.get("_key").and_then(Value::as_str).map(str::to_owned)
}
