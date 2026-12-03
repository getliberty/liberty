//! JSON Schemas of the ids and other checked texts (API versions, e-mail
//! addresses) that appear in command inputs (feature `schemars`), so a tool
//! schema tells an agent the format and the console's generated validators
//! refuse what the server refuses. Every pattern and length is built from
//! the constants the validators use. `maxLength` counts characters where
//! a validator counts bytes: equal for the ASCII-only ids, an upper bound
//! for an e-mail address.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};

use crate::api_version::{self, ApiVersion};
use crate::id::manage::{dataset_selector, email, segment};
use crate::id::segment_char::SEGMENT_CLASS;
use crate::id::{
    AccessRequestId, CorsOriginId, DatasetName, DatasetSelector, EmailAddress, GraphqlTag,
    InviteId, KeyId, OrganizationId, ProjectId, RobotId, UserId, WebhookId, dataset, project,
};

/// Implements `JsonSchema` for `$id` as a string matching `$pattern`, at
/// most `$max` characters long.
macro_rules! string_id_schema {
    ($($id:ident: $pattern:expr, $max:expr;)*) => {$(
        impl JsonSchema for $id {
            fn schema_name() -> Cow<'static, str> {
                stringify!($id).into()
            }

            fn inline_schema() -> bool {
                true
            }

            fn json_schema(_: &mut SchemaGenerator) -> Schema {
                json_schema!({
                    "type": "string",
                    "pattern": $pattern,
                    "minLength": 1,
                    "maxLength": $max,
                })
            }
        }
    )*};
}

string_id_schema! {
    ProjectId: format!("^[{}]+$", project::CLASS), project::MAX_LEN;
    DatasetName: format!("^~?[{}][{SEGMENT_CLASS}]*$", dataset::START_CLASS), dataset::MAX_LEN + 1;
    OrganizationId: format!("^[{SEGMENT_CLASS}]+$"), segment::MAX_LEN;
    UserId: format!("^[{SEGMENT_CLASS}]+$"), segment::MAX_LEN;
    RobotId: format!("^[{SEGMENT_CLASS}]+$"), segment::MAX_LEN;
    WebhookId: format!("^[{SEGMENT_CLASS}]+$"), segment::MAX_LEN;
    InviteId: format!("^[{SEGMENT_CLASS}]+$"), segment::MAX_LEN;
    AccessRequestId: format!("^[{SEGMENT_CLASS}]+$"), segment::MAX_LEN;
    GraphqlTag: format!("^[{SEGMENT_CLASS}]+$"), segment::MAX_LEN;
    KeyId: format!("^[{SEGMENT_CLASS}]+$"), segment::MAX_LEN;
    DatasetSelector: format!(
        "^(?:\\{}|~?[{}][{SEGMENT_CLASS}]*)$", dataset_selector::ALL, dataset::START_CLASS
    ), dataset::MAX_LEN + 1;
    EmailAddress: email::PATTERN, EmailAddress::MAX_BYTES;
    ApiVersion: api_version::schema_pattern(), api_version::MAX_LEN;
}

impl JsonSchema for CorsOriginId {
    fn schema_name() -> Cow<'static, str> {
        "CorsOriginId".into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "integer", "minimum": 1 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::segment_char::is_segment_char;

    /// Whether the regular-expression class `class` (ranges `x-y`, single
    /// characters, a trailing literal `-`) contains `c`.
    fn class_contains(class: &str, c: char) -> bool {
        let chars: Vec<char> = class.chars().collect();
        let mut rest = chars.as_slice();
        while let Some((&first, tail)) = rest.split_first() {
            if let ['-', last, more @ ..] = tail {
                if (first..=*last).contains(&c) {
                    return true;
                }
                rest = more;
            } else {
                if first == c {
                    return true;
                }
                rest = tail;
            }
        }
        false
    }

    #[test]
    fn character_classes_agree_with_the_validators() {
        for byte in 0u8..128 {
            let c = char::from(byte);
            assert_eq!(
                class_contains(SEGMENT_CLASS, c),
                is_segment_char(c),
                "{c:?}"
            );
            let one = c.to_string();
            assert_eq!(
                class_contains(project::CLASS, c),
                one.parse::<ProjectId>().is_ok() && !c.is_ascii_uppercase(),
                "{c:?}"
            );
            assert_eq!(
                class_contains(dataset::START_CLASS, c),
                one.parse::<DatasetName>().is_ok(),
                "{c:?}"
            );
        }
    }

    #[test]
    fn longest_valid_ids_fit_the_schema_length() {
        let schema = |s: Schema| s.get("maxLength").and_then(serde_json::Value::as_u64);
        let mut generator = SchemaGenerator::default();
        let longest_dataset = format!("~{}", "a".repeat(dataset::MAX_LEN));
        assert!(longest_dataset.parse::<DatasetName>().is_ok());
        assert_eq!(
            schema(DatasetName::json_schema(&mut generator)),
            u64::try_from(longest_dataset.len()).ok()
        );
        assert!(longest_dataset.parse::<DatasetSelector>().is_ok());
        assert_eq!(
            schema(DatasetSelector::json_schema(&mut generator)),
            u64::try_from(longest_dataset.len()).ok()
        );
        let longest_version = "v2025-12-31";
        assert!(longest_version.parse::<ApiVersion>().is_ok());
        assert_eq!(
            schema(ApiVersion::json_schema(&mut generator)),
            u64::try_from(longest_version.len()).ok()
        );
    }

    #[test]
    fn api_version_pattern_names_every_shape_the_parser_takes() {
        assert_eq!(
            api_version::schema_pattern(),
            "^v(?:1|X|[0-9]{4}-[0-9]{2}-[0-9]{2})$"
        );
    }
}
