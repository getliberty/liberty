//! Parsing of single parameter values: flags, `$name` JSON values and
//! one-of choices, shared by the query, doc and listen parameter structs.

use super::error::ParamError;

/// What a flag sent without a value (`?flag`, `?flag=`) means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bare {
    /// The flag is on (`includeAllVersions` on `/data/doc`).
    True,
    /// The flag needs a value: a bare flag is refused (`excludeContent`).
    Refused,
    /// A bare flag is not a boolean (listen flags).
    NotBoolean,
}

/// `true` or `false`; a bare flag as `bare` says.
pub(crate) fn flag(name: &'static str, value: &str, bare: Bare) -> Result<bool, ParamError> {
    match (value, bare) {
        ("true", _) | ("", Bare::True) => Ok(true),
        ("false", _) => Ok(false),
        ("", Bare::Refused) => Err(ParamError::MissingValue { name }),
        _ => Err(ParamError::NotBoolean {
            name,
            value: value.to_owned(),
        }),
    }
}

/// The JSON value of `$name=<value>`. `name` is the parameter without its
/// `$`.
pub(crate) fn json(name: &str, value: &str) -> Result<serde_json::Value, ParamError> {
    serde_json::from_str(value).map_err(|error| ParamError::InvalidJson {
        name: format!("${name}"),
        value: value.to_owned(),
        reason: error.to_string(),
    })
}

/// The index of `value` in `choices`.
pub(crate) fn choice(
    name: &'static str,
    value: &str,
    choices: &'static [&'static str],
) -> Result<usize, ParamError> {
    choices
        .iter()
        .position(|choice| *choice == value)
        .ok_or_else(|| ParamError::InvalidChoice {
            name,
            value: value.to_owned(),
            expected: choices,
        })
}

/// `value` as a `T` (a count, a timestamp, an id); a value its type
/// refuses is [`ParamError::Invalid`] with the type's reason.
pub(crate) fn typed<T>(name: &'static str, value: &str) -> Result<T, ParamError>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    value.parse().map_err(|error: T::Err| ParamError::Invalid {
        name,
        value: value.to_owned(),
        reason: error.to_string(),
    })
}

/// Sets `slot` to `value` the first time; a second occurrence is
/// [`ParamError::Repeated`].
pub(crate) fn once<T>(
    slot: &mut Option<T>,
    name: &'static str,
    value: T,
) -> Result<(), ParamError> {
    if slot.is_some() {
        return Err(ParamError::Repeated { name });
    }
    *slot = Some(value);
    Ok(())
}

/// The names a query-string parser does not know. Each parser reads every
/// pair first, so value errors are reported before these; then
/// [`UnknownNames::refuse`] reports every unknown name at once, in order.
#[derive(Debug, Default)]
pub(crate) struct UnknownNames(Vec<String>);

impl UnknownNames {
    /// Notes `name` as unknown.
    pub(crate) fn push(&mut self, name: impl Into<String>) {
        self.0.push(name.into());
    }

    /// `Ok` when every name was known, else [`ParamError::Unknown`] with
    /// the unknown names in the order they came.
    pub(crate) fn refuse(self) -> Result<(), ParamError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(ParamError::Unknown(self.0))
        }
    }
}

/// Parses a `$name=<JSON>` query parameter into `params`, returning `Ok(true)`
/// when `name` started with `$` or `Ok(false)` when it is a regular parameter.
pub(crate) fn dollar_param(
    params: &mut serde_json::Map<String, serde_json::Value>,
    name: &str,
    value: &str,
) -> Result<bool, ParamError> {
    let Some(param) = name.strip_prefix('$') else {
        return Ok(false);
    };
    params.insert(param.to_owned(), json(param, value)?);
    Ok(true)
}

/// Parses every `(name, value)` pair into a default `T` via `accept` (which
/// returns `Ok(true)` when it handled `name` and `Ok(false)` when `name` is
/// unknown). Value errors are returned first, in order; then every unknown
/// name is refused at once.
pub(crate) fn parse_known<T: Default>(
    pairs: &[(String, String)],
    mut accept: impl FnMut(&mut T, &str, &str) -> Result<bool, ParamError>,
) -> Result<T, ParamError> {
    let mut parsed = T::default();
    let mut unknown = UnknownNames::default();
    for (name, value) in pairs {
        if !accept(&mut parsed, name, value)? {
            unknown.push(name);
        }
    }
    unknown.refuse()?;
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_accept_true_and_false_and_treat_bare_as_told() {
        assert_eq!(flag("f", "true", Bare::Refused), Ok(true));
        assert_eq!(flag("f", "false", Bare::Refused), Ok(false));
        assert_eq!(flag("f", "", Bare::True), Ok(true));
        assert_eq!(
            flag("f", "", Bare::Refused),
            Err(ParamError::MissingValue { name: "f" })
        );
        assert!(matches!(
            flag("f", "", Bare::NotBoolean),
            Err(ParamError::NotBoolean { .. })
        ));
        assert!(matches!(
            flag("f", "1", Bare::True),
            Err(ParamError::NotBoolean { .. })
        ));
    }

    #[test]
    fn json_values_must_be_json() {
        assert_eq!(json("a", "\"x\""), Ok(serde_json::json!("x")));
        assert_eq!(json("a", "[1,2]"), Ok(serde_json::json!([1, 2])));
        assert_eq!(
            json("a", "x"),
            Err(ParamError::InvalidJson {
                name: "$a".into(),
                value: "x".into(),
                reason: "expected value at line 1 column 1".into(),
            })
        );
    }

    #[test]
    fn once_refuses_a_second_value() {
        let mut slot = None;
        assert_eq!(once(&mut slot, "tag", 1), Ok(()));
        assert_eq!(
            once(&mut slot, "tag", 2),
            Err(ParamError::Repeated { name: "tag" })
        );
        assert_eq!(slot, Some(1));
    }
}
