//! A change's `transition` relative to a filter,
//! from whether the document matched before and after.

use liberty_wire::Transition;

/// `None` when the document matched neither before nor after (no event).
pub(crate) fn transition(before: bool, after: bool) -> Option<Transition> {
    match (before, after) {
        (false, false) => None,
        (false, true) => Some(Transition::Appear),
        (true, true) => Some(Transition::Update),
        (true, false) => Some(Transition::Disappear),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appear_update_disappear_from_filter_before_and_after() {
        assert_eq!(transition(false, false), None);
        assert_eq!(transition(false, true), Some(Transition::Appear));
        assert_eq!(transition(true, true), Some(Transition::Update));
        assert_eq!(transition(true, false), Some(Transition::Disappear));
    }
}
