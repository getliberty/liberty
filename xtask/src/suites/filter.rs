//! The one case selection every suite applies: an exact set of case ids
//! (`verify --cases-from`), a substring of the id or name (`--filter`), both,
//! or everything.

use std::collections::BTreeSet;

use crate::report::CaseId;

/// Which cases of a suite run. Both parts must hold when both are set.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// Keep cases whose id or name contains this text.
    text: Option<String>,
    /// Keep exactly these cases.
    cases: Option<BTreeSet<CaseId>>,
}

impl Filter {
    /// Every case.
    pub fn all() -> Self {
        Self::default()
    }

    /// `text` in the case id or name; `None` selects every case.
    pub fn containing(text: Option<String>) -> Self {
        Self { text, cases: None }
    }

    /// Exactly the cases `ids` (of any suite; each suite keeps its own).
    #[must_use]
    pub fn with_cases(mut self, ids: impl IntoIterator<Item = CaseId>) -> Self {
        self.cases = Some(ids.into_iter().collect());
        self
    }

    /// Whether every case is selected.
    pub fn is_all(&self) -> bool {
        self.text.is_none() && self.cases.is_none()
    }

    /// Whether the case `id` named `name` is selected.
    pub fn selects(&self, id: &CaseId, name: &str) -> bool {
        self.cases.as_ref().is_none_or(|cases| cases.contains(id))
            && self
                .text
                .as_deref()
                .is_none_or(|text| id.to_string().contains(text) || name.contains(text))
    }

    /// The selection in words, for reports; `None` when every case runs.
    pub fn describe(&self) -> Option<String> {
        let cases = self
            .cases
            .as_ref()
            .map(|c| format!("{} listed case id(s)", c.len()));
        let text = self.text.as_ref().map(|t| format!("containing `{t}`"));
        match (cases, text) {
            (None, None) => None,
            (Some(one), None) | (None, Some(one)) => Some(one),
            (Some(cases), Some(text)) => Some(format!("{cases} {text}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Filter;
    use crate::report::CaseId;

    fn id(text: &str) -> CaseId {
        text.parse().expect("case id")
    }

    #[test]
    fn selects_by_text_by_exact_ids_or_both() {
        let all = Filter::all();
        assert!(all.is_all() && all.selects(&id("s:a"), "a") && all.describe().is_none());

        let text = Filter::containing(Some("needle".into()));
        assert!(text.selects(&id("s:needle-1"), "x"));
        assert!(text.selects(&id("s:x"), "the needle"));
        assert!(!text.selects(&id("s:x"), "x"));

        let exact = Filter::all().with_cases([id("s:a")]);
        assert!(exact.selects(&id("s:a"), "a"));
        assert!(
            !exact.selects(&id("s:ab"), "a"),
            "ids match exactly, not as substrings"
        );
        assert_eq!(exact.describe().as_deref(), Some("1 listed case id(s)"));

        let both = Filter::containing(Some("b".into())).with_cases([id("s:a"), id("s:b")]);
        assert!(both.selects(&id("s:b"), "b") && !both.selects(&id("s:a"), "a"));
        assert!(!both.is_all());
    }
}
