//! The reason of a case no correct server can pass: the hosted API itself
//! answers it otherwise than the upstream test's canned answer, as an
//! oracle fixture (`conformance/fixtures/oracle/<fixture>.json`) recorded.
//! `unpassable: <fixture>`, one generated text, so a seeding suite writes
//! it and `check_reason` accepts it on a `fail` entry.

/// How every unpassable reason starts.
const PREFIX: &str = "unpassable: ";

/// The reason of a case the hosted API answers as oracle `fixture` shows.
pub fn unpassable_reason(fixture: &str) -> String {
    format!("{PREFIX}{fixture}")
}

/// The oracle fixture an unpassable `reason` cites, if it is one.
pub fn unpassable_fixture(reason: &str) -> Option<&str> {
    reason
        .strip_prefix(PREFIX)
        .filter(|fixture| is_fixture_name(fixture))
}

/// An oracle fixture's file stem: lowercase words joined by `-`.
fn is_fixture_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::{unpassable_fixture, unpassable_reason};

    #[test]
    fn the_reason_names_its_fixture_and_reads_back() {
        let reason = unpassable_reason("document-actions");
        assert_eq!(reason, "unpassable: document-actions");
        assert_eq!(unpassable_fixture(&reason), Some("document-actions"));
    }

    #[test]
    fn other_reasons_cite_no_fixture() {
        assert_eq!(unpassable_fixture("milestone: M5"), None);
        assert_eq!(unpassable_fixture("unpassable: "), None);
        assert_eq!(unpassable_fixture("unpassable: Some Prose"), None);
        assert_eq!(unpassable_fixture("unpassable:document-actions"), None);
    }
}
