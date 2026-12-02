//! Which compose project belongs to which checkout.

use camino::Utf8Path;

use crate::workspace;

/// Every test project's name starts with this; the shared dev project is
/// `liberty`, so no prefix of it matches.
const PREFIX: &str = "liberty-test-";

/// The compose project of one checkout's test server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project(String);

impl Project {
    /// The project of the checkout whose workspace root is `root`: a stable
    /// function of the path, so the same checkout finds its server again.
    pub fn of_checkout(root: &Utf8Path) -> Self {
        Self(format!("{PREFIX}{}", workspace::checkout_hash(root)))
    }

    /// The project called `name`, if it is one of ours.
    pub fn named(name: &str) -> Option<Self> {
        name.starts_with(PREFIX).then(|| Self(name.to_owned()))
    }

    pub fn name(&self) -> &str {
        &self.0
    }

    /// The checkout's path hash (lowercase hex), to scope other per-checkout
    /// names (a kept database) on a server several checkouts share.
    pub fn checkout_hash(&self) -> &str {
        &self.0[PREFIX.len()..]
    }
}

/// The projects in `listing` (one `<checkout path>\t<project>` per line, as
/// `docker ps` prints the labels) whose checkout no longer exists according
/// to `exists`. Lines of projects outside our naming are never listed, so a
/// stray label cannot make prune remove somebody else's project.
pub(super) fn stale_projects(listing: &str, exists: impl Fn(&Utf8Path) -> bool) -> Vec<Project> {
    let mut stale: Vec<Project> = listing
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .filter(|(checkout, _)| !exists(Utf8Path::new(checkout)))
        .filter_map(|(_, project)| Project::named(project))
        .collect();
    stale.sort_by(|a, b| a.0.cmp(&b.0));
    stale.dedup();
    stale
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;

    use super::{PREFIX, Project, stale_projects};

    #[test]
    fn a_checkout_always_gets_the_same_project() {
        let path = Utf8Path::new("/work/a");
        assert_eq!(Project::of_checkout(path), Project::of_checkout(path));
    }

    #[test]
    fn two_checkouts_never_share_a_project() {
        let (a, b) = (
            Project::of_checkout(Utf8Path::new("/work/a")),
            Project::of_checkout(Utf8Path::new("/work/b")),
        );
        assert_ne!(a, b);
    }

    #[test]
    fn a_name_is_a_valid_compose_project_and_not_the_shared_one() {
        let project = Project::of_checkout(Utf8Path::new("/Users/me/My Projects/ü"));
        let name = project.name();
        assert!(name.starts_with(PREFIX), "{name}");
        assert_ne!(name, "liberty");
        assert!(
            name.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
            "{name}"
        );
    }

    #[test]
    fn prune_lists_only_our_projects_of_missing_checkouts() {
        let listing = "/gone\tliberty-test-aaa\n/here\tliberty-test-bbb\n\
                       /gone\tliberty-test-aaa\n/gone\tliberty\n";
        let stale = stale_projects(listing, |path| path == "/here");
        assert_eq!(stale, [Project(String::from("liberty-test-aaa"))]);
    }
}
