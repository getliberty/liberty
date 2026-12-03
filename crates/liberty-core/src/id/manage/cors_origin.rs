//! The id of a project's CORS origin: Sanity answers it as a JSON number
//! (`GET /projects/<p>/cors` → `[{"id": 123, …}]`) and the CLI deletes by it.

use nutype::nutype;

/// A CORS origin row id: a positive integer (the `cors_origins` identity).
#[nutype(
    validate(greater = 0),
    derive(
        Debug,
        Clone,
        Copy,
        PartialEq,
        Eq,
        PartialOrd,
        Ord,
        Hash,
        Display,
        FromStr,
        TryFrom,
        Into,
        Serialize,
        Deserialize
    )
)]
pub struct CorsOriginId(i64);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn travels_as_a_json_number_and_must_be_positive() {
        let id: CorsOriginId = serde_json::from_str("123").unwrap();
        assert_eq!(serde_json::to_string(&id).unwrap(), "123");
        assert!(serde_json::from_str::<CorsOriginId>("0").is_err());
        assert!(serde_json::from_str::<CorsOriginId>("\"123\"").is_err());
    }
}
