//! Which datasets a webhook listens to: one named dataset, or `*` for every
//! dataset of the project (Sanity's webhooks API).

use std::str::FromStr;

use serde_with::{DeserializeFromStr, SerializeDisplay};

use crate::id::{DatasetName, DatasetNameError};

/// The text that selects every dataset.
pub(crate) const ALL: &str = "*";

/// A webhook's `dataset`: `*` or a dataset name.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, SerializeDisplay, DeserializeFromStr, strum::Display,
)]
pub enum DatasetSelector {
    /// `*`: every dataset of the project.
    #[strum(to_string = "*")]
    All,
    /// One dataset.
    #[strum(transparent)]
    One(DatasetName),
}

impl FromStr for DatasetSelector {
    type Err = DatasetNameError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text == ALL {
            Ok(Self::All)
        } else {
            text.parse().map(Self::One)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn star_selects_all_and_names_select_one() {
        let all: DatasetSelector = serde_json::from_str("\"*\"").unwrap();
        assert_eq!(all, DatasetSelector::All);
        assert_eq!(serde_json::to_string(&all).unwrap(), "\"*\"");
        let one: DatasetSelector = "production".parse().unwrap();
        assert_eq!(one.to_string(), "production");
        assert!("**".parse::<DatasetSelector>().is_err());
    }
}
