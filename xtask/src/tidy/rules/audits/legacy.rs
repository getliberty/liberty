//! The frozen legacy row ids: numbered rows of the audits before the
//! `<area>/<slug>` scheme (structure audit §4). Commits, plans and comments
//! cite them, so they are never renumbered; captured at the migration
//! commit, this list only shrinks (a row deleted in a sweep may leave it).

/// Code audit 2026-12-03 rows `1`–`42`.
const CODE: std::ops::RangeInclusive<u32> = 1..=42;
/// Code audit round 2 rows `R2-1`–`R2-36`.
const ROUND_2: std::ops::RangeInclusive<u32> = 1..=36;
/// Security audit rows `SEC-1`–`SEC-15`.
const SECURITY: std::ops::RangeInclusive<u32> = 1..=15;

/// Is `id` one of the frozen legacy ids?
pub(super) fn is_legacy(id: &str) -> bool {
    let number = |text: &str, range: &std::ops::RangeInclusive<u32>| {
        !text.starts_with('0')
            && text.bytes().all(|b| b.is_ascii_digit())
            && text.parse::<u32>().is_ok_and(|n| range.contains(&n))
    };
    if let Some(n) = id.strip_prefix("R2-") {
        number(n, &ROUND_2)
    } else if let Some(n) = id.strip_prefix("SEC-") {
        number(n, &SECURITY)
    } else {
        number(id, &CODE)
    }
}

#[cfg(test)]
mod tests {
    use super::is_legacy;

    #[test]
    fn only_the_frozen_numbers_are_legacy() {
        for id in ["1", "42", "R2-1", "R2-36", "SEC-15"] {
            assert!(is_legacy(id), "{id}");
        }
        for id in ["0", "43", "01", "R2-37", "SEC-16", "SEC-x", "R3-1", ""] {
            assert!(!is_legacy(id), "{id}");
        }
    }
}
