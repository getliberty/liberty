//! Grant rows of `GET /projects/{id}/datasets/{ds}/acl`. Studio evaluates each `filter` with
//! groq-js against a document to decide what the user may do with it.

use serde::{Deserialize, Serialize};

/// One grant: a GROQ filter and the permissions it gives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantRow {
    /// The GROQ filter selecting the documents.
    pub filter: String,
    /// `read`, `create`, `update`, `history`, `editHistory`.
    pub permissions: Vec<String>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn grant_row_round_trips() {
        let value = json!({"filter": "_id in path(\"**\")", "permissions": ["read"]});
        let row: GrantRow = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&row).unwrap(), value);
    }
}
