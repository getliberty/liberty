//! The rules a lowered `match` follows (GROQ 1.x, legacy `0.1`,
//! `text::query`), and `left match right` under them.

use super::pattern::{MatchPattern, elements};
use crate::semantics::meter::{Free, Meter, Work};
use crate::value::Value;

/// Which rules a lowered `match` follows, chosen once at lowering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MatchRules {
    /// GROQ 1.x: never null; the terms may match tokens of different
    /// strings of an array; over-long terms are truncated.
    Modern,
    /// Legacy GROQ `0.1`:
    /// null when either side is null or an array holding null; an array on
    /// the left matches only when one of its strings matches every term;
    /// over-long terms are dropped.
    Legacy,
    /// The right-hand side was `text::query(q)`: the pattern is `q`, read
    /// with Sanity's search syntax (`semantics::text_query`); never null.
    TextQuery,
}

/// `left match right`, never null.
pub(crate) fn text_match(left: &Value, right: &Value) -> Value {
    Value::Bool(MatchPattern::new(right).is_some_and(|pattern| pattern.matches(left)))
}

impl MatchRules {
    /// `subject match pattern` for a pattern compiled under these rules,
    /// paying its work to `work` as [`MatchPattern::matches_metered`].
    pub(crate) fn apply_metered<M: Meter>(
        self,
        pattern: &MatchPattern,
        subject: &Value,
        work: &mut Work<M>,
    ) -> Result<Value, M::Stop> {
        match self {
            Self::Modern | Self::TextQuery => {
                Ok(Value::Bool(pattern.matches_metered(subject, work)?))
            }
            Self::Legacy => {
                // Checking for null walks an array subject, and so does the
                // search for one string that matches: a unit per element each.
                work.add(elements(subject).saturating_mul(2))?;
                if holds_null(subject) {
                    return Ok(Value::Null);
                }
                match subject {
                    Value::Array(items) => {
                        for item in items.iter().filter(|item| item.as_str().is_some()) {
                            if pattern.matches_metered(item, work)? {
                                return Ok(Value::Bool(true));
                            }
                        }
                        Ok(Value::Bool(false))
                    }
                    _ => Ok(Value::Bool(pattern.matches_metered(subject, work)?)),
                }
            }
        }
    }

    /// `left match right` under these rules, compiling `right`.
    pub(crate) fn text_match(self, left: &Value, right: &Value) -> Value {
        let Ok(matched) = self.text_match_metered(left, right, &mut Work::new(Free));
        matched
    }

    /// [`text_match`](Self::text_match), paying its work to `work`.
    pub(crate) fn text_match_metered<M: Meter>(
        self,
        left: &Value,
        right: &Value,
        work: &mut Work<M>,
    ) -> Result<Value, M::Stop> {
        // Compiled first: compiling pays for walking an array pattern, which
        // the null check walks too; an array holding null compiles to `None`.
        let pattern = MatchPattern::compile_metered(right, self, work)?;
        if self == Self::Legacy && holds_null(right) {
            return Ok(Value::Null);
        }
        match pattern {
            Some(pattern) => self.apply_metered(&pattern, left, work),
            None => Ok(Value::Bool(false)),
        }
    }
}

/// Null, or an array with a null element.
fn holds_null(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.iter().any(Value::is_null),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{MatchPattern, MatchRules, text_match};
    use crate::value::Value;

    const TEXT: &str = "hello world FOO-bar ding.dong A.B.C.s! посчастливится!";

    fn matches(left: serde_json::Value, right: serde_json::Value) -> bool {
        text_match(&Value::from(left), &Value::from(right)) == Value::Bool(true)
    }

    #[test]
    fn suite_text_examples() {
        for (pattern, expected) in [
            ("foo", true),
            ("foo-bar", true),
            ("hello", true),
            ("hello world", true),
            ("HELLO", true),
            ("HELLO WORLD", true),
            ("посчастливится", true),
            ("A.B.C.s", true),
            ("ding.dong", true),
            ("foos", false),
            ("hell", false),
            ("ding dong", false),
            ("fo", false),
            ("fo bar", false),
        ] {
            assert_eq!(matches(json!(TEXT), json!(pattern)), expected, "{pattern}");
        }
    }

    #[test]
    fn suite_wildcard_examples() {
        for pattern in [
            "hello*",
            "hel*",
            "*ld",
            "h*l*o",
            "hel* bar",
            "hello bar*",
            "ding*",
            "ding.*",
            "ding.*ong",
            "*dong",
            "*.dong",
            "*",
            "foo",
            "bar",
            "foo-bar",
        ] {
            assert!(matches(json!(TEXT), json!(pattern)), "{pattern}");
        }
        assert!(matches(json!(TEXT), json!(["hel*", "bar"])));
        assert!(matches(json!(TEXT), json!(["hello", "foo"])));
    }

    #[test]
    fn arrays_on_the_left_contribute_their_strings() {
        assert!(matches(json!(["abc"]), json!("abc")));
        assert!(matches(json!(["abc", "def"]), json!("abc")));
        assert!(!matches(json!(["def"]), json!("abc")));
        assert!(!matches(json!([]), json!("abc")));
        assert!(matches(json!(["alpha", "beta"]), json!("beta")));
        assert!(!matches(json!([["alpha"], "beta"]), json!("alpha")));
        assert!(matches(
            json!(["alpha beta", "gamma"]),
            json!(["alpha", "beta"])
        ));
    }

    #[test]
    fn every_pattern_must_match() {
        assert!(matches(json!("alpha beta"), json!(["alpha", "beta"])));
        assert!(!matches(json!("alpha"), json!(["alpha", "beta"])));
    }

    #[test]
    fn non_string_patterns_never_match() {
        assert!(!matches(json!("alpha"), json!(["alpha", 42])));
        for pattern in [
            json!(123),
            json!({}),
            json!([1]),
            json!(["1", 2]),
            json!(true),
            json!(null),
        ] {
            assert!(!matches(json!(""), pattern.clone()), "{pattern}");
            assert!(!matches(json!("1"), pattern.clone()), "{pattern}");
        }
    }

    #[test]
    fn non_text_subjects_never_match() {
        for subject in [
            json!({}),
            json!([1]),
            json!(123),
            json!(true),
            json!(false),
            json!(null),
        ] {
            assert!(!matches(subject.clone(), json!("")), "{subject}");
            assert!(!matches(subject.clone(), json!("*")), "{subject}");
        }
    }

    #[test]
    fn empty_patterns_and_texts_never_match() {
        assert!(!matches(json!(""), json!("")));
        assert!(!matches(json!("abc"), json!("")));
        assert!(!matches(json!("abc"), json!([])));
        assert!(!matches(json!(""), json!("*")));
    }

    #[test]
    fn compiled_patterns_are_reusable() {
        let pattern = MatchPattern::new(&Value::from("hel* bar"));
        let pattern = pattern.as_ref();
        assert!(pattern.is_some_and(|p| p.matches(&Value::from(TEXT))));
        assert!(pattern.is_some_and(|p| !p.matches(&Value::from("hello"))));
        assert!(pattern.is_some_and(|p| p.matches(&Value::from("bar HELP"))));
        assert_eq!(MatchPattern::new(&Value::from(1.0)), None);
    }

    #[test]
    fn more_than_64_terms_are_all_required() {
        let words: Vec<String> = (0..100).map(|i| format!("w{i}")).collect();
        let text = Value::from(words.join(" "));
        let all = Value::from(words.join(" "));
        assert!(MatchPattern::new(&all).is_some_and(|p| p.matches(&text)));
        let one_more = Value::from(format!("{} w100", words.join(" ")));
        assert!(MatchPattern::new(&one_more).is_some_and(|p| !p.matches(&text)));
    }

    fn legacy(left: serde_json::Value, right: serde_json::Value) -> Value {
        MatchRules::Legacy.text_match(&Value::from(left), &Value::from(right))
    }

    #[test]
    fn legacy_nulls_make_match_null() {
        assert_eq!(legacy(json!("text"), json!(null)), Value::Null);
        assert_eq!(legacy(json!(null), json!("text")), Value::Null);
        assert_eq!(legacy(json!(["a", null]), json!("foo")), Value::Null);
        assert_eq!(legacy(json!("text"), json!(["text", null])), Value::Null);
        assert_eq!(legacy(json!("text"), json!("text")), Value::Bool(true));
    }

    #[test]
    fn legacy_terms_must_match_one_string_of_an_array() {
        assert_eq!(
            legacy(json!(["k3", "the one reduced"]), json!(["k3", "reduced"])),
            Value::Bool(false)
        );
        assert_eq!(
            legacy(json!(["k3", "what is reduced"]), json!(["what", "reduced"])),
            Value::Bool(true)
        );
        assert_eq!(
            MatchRules::Modern.text_match(
                &Value::from(json!(["k3", "the one reduced"])),
                &Value::from(json!(["k3", "reduced"]))
            ),
            Value::Bool(true)
        );
    }
}
