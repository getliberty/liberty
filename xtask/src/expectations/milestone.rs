//! The milestone vocabulary of `docs/roadmap.md`, typed: the one home of
//! how an expectation reason names a milestone (`milestone: M<n>` or
//! `milestone: Later`) and of the order they come in.

use std::fmt;
use std::str::FromStr;

/// A roadmap milestone. Orders by delivery: `M1 < M2 < … < M10 < Later`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Milestone {
    /// `M<n>`, n ≥ 1.
    Numbered(u16),
    /// The roadmap's "Later" row: a feature no numbered milestone plans.
    Later,
}

/// The prefix of a reason that names a milestone.
const PREFIX: &str = "milestone: ";
const LATER: &str = "Later";

impl Milestone {
    /// The milestone a reason names, if it is exactly `milestone: <name>`.
    pub fn from_reason(reason: &str) -> Option<Self> {
        reason.strip_prefix(PREFIX)?.parse().ok()
    }

    /// The expectation reason of a case this milestone makes pass.
    pub fn reason(self) -> String {
        format!("{PREFIX}{self}")
    }
}

impl fmt::Display for Milestone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Numbered(n) => write!(f, "M{n}"),
            Self::Later => f.write_str(LATER),
        }
    }
}

/// Why a name is no milestone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotAMilestone(String);

impl fmt::Display for NotAMilestone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` is not `M<n>` or `{LATER}`", self.0)
    }
}

impl std::error::Error for NotAMilestone {}

impl FromStr for Milestone {
    type Err = NotAMilestone;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        if name == LATER {
            return Ok(Self::Later);
        }
        name.strip_prefix('M')
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|n| n.parse::<u16>().ok())
            .filter(|n| *n >= 1)
            .map(Self::Numbered)
            .ok_or_else(|| NotAMilestone(name.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::Milestone;

    #[test]
    fn reasons_round_trip_and_nothing_else_parses() {
        for name in ["M1", "M12", "Later"] {
            let milestone: Milestone = name.parse().unwrap();
            assert_eq!(milestone.to_string(), name);
            assert_eq!(Milestone::from_reason(&milestone.reason()), Some(milestone));
        }
        for bad in ["M", "M0", "Mx", "later", "m1", "M+1", ""] {
            assert!(bad.parse::<Milestone>().is_err(), "{bad}");
        }
        assert_eq!(Milestone::from_reason("milestone:M1"), None);
    }

    #[test]
    fn milestones_order_by_delivery_not_by_text() {
        let mut names: Vec<Milestone> = ["Later", "M10", "M2", "M1"]
            .iter()
            .map(|n| n.parse().unwrap())
            .collect();
        names.sort();
        let sorted: Vec<String> = names.iter().map(ToString::to_string).collect();
        assert_eq!(sorted, ["M1", "M2", "M10", "Later"]);
    }
}
