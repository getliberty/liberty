//! The base revision the monotonic rule compares against, and running `git`.

use std::io::Write as _;

use camino::Utf8Path;

use super::integration_branch::integration_branch;
use super::{Finding, Rule};
use crate::process;

/// A git revision as git accepts it on the command line (a sha, a branch, a
/// tag, `HEAD~2`): checked once where it enters, so it can never be read as
/// an option (`-…`) or split into two arguments.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(transparent)]
pub struct GitRev(String);

impl GitRev {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::str::FromStr for GitRev {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !text.is_empty()
                && !text.starts_with('-')
                && !text.contains(|c: char| c.is_whitespace() || c.is_control()),
            "`{text}` is not a git revision (empty, starting with `-`, or containing whitespace)"
        );
        Ok(Self(text.to_owned()))
    }
}

impl std::fmt::Display for GitRev {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The branches whose merge-base with `HEAD` is the main base, in order of
/// preference: CI checkouts often have only the remote-tracking branch.
const MAIN_BRANCHES: &[&str] = &["origin/main", "main"];

/// A default base revision. Two kinds, by what they guard:
/// - [`selection_base`]: what a change reaches (`verify --affected`). It
///   follows the branch's upstream integration branch, a local git setting.
/// - [`integrity_base`]: what tidy's integrity rules compare against
///   (expectations and the tidy baseline only shrink). Nothing a branch
///   configures may narrow it, so it is never newer than the main base.
#[derive(Debug)]
pub struct Base {
    pub rev: GitRev,
    /// Which branch the merge-base was taken with, for the reader.
    pub source: BaseSource,
    /// Set when no branch was usable and `HEAD` stands in: an error in CI
    /// (the `CI` variable is set), a warning locally.
    pub fallback: Option<Finding>,
}

/// The branch a [`Base`] is the merge-base with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BaseSource {
    /// The checked-out branch's upstream: the integration branch it merges into.
    Upstream(String),
    /// One of [`MAIN_BRANCHES`].
    Main(&'static str),
    /// The older of the merge-bases with the upstream and with a main branch:
    /// an integrity base on a branch with an upstream.
    OlderOf {
        upstream: String,
        main: &'static str,
    },
    /// No branch had a merge-base with `HEAD`.
    Head,
}

impl std::fmt::Display for Base {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let rev = &self.rev;
        match &self.source {
            BaseSource::Upstream(branch) => write!(
                f,
                "{rev} (the merge-base with `{branch}`, this branch's upstream)"
            ),
            BaseSource::Main(branch) => write!(
                f,
                "{rev} (the merge-base with `{branch}`: this branch has no integration upstream; \
                 set one with `git branch --set-upstream-to=<integration branch>`)"
            ),
            BaseSource::OlderOf { upstream, main } => write!(
                f,
                "{rev} (the older of the merge-bases with `{upstream}` and `{main}`)"
            ),
            BaseSource::Head => write!(f, "{rev} (no merge-base with any base branch)"),
        }
    }
}

/// The base for selecting what a change reaches: the merge-base of `HEAD`
/// with the branch's upstream ([`integration_branch`]), else the main base,
/// else `HEAD`.
pub fn selection_base(root: &Utf8Path) -> anyhow::Result<Base> {
    if let Some(upstream) = integration_branch(root)?
        && let Some(rev) = merge_base_with(root, &upstream)?
    {
        return Ok(found(rev, BaseSource::Upstream(upstream)));
    }
    Ok(match main_base(root)? {
        Some((rev, main)) => found(rev, BaseSource::Main(main)),
        None => head_fallback(),
    })
}

/// [`selection_base`] for a command that names its base before it runs
/// (`verify --affected`, `mutants --changed`): the `HEAD` fallback, if
/// any, is printed to stderr as a warning, and the run goes on.
pub(crate) fn selection_base_warned(root: &Utf8Path) -> anyhow::Result<Base> {
    let base = selection_base(root)?;
    if let Some(warning) = &base.fallback {
        writeln!(std::io::stderr().lock(), "warning: {warning}")?;
    }
    Ok(base)
}

/// The base for the integrity rules: the main base, or the older of it and
/// the upstream merge-base when the branch has an upstream. A branch's own
/// git config (an upstream at a sibling that already holds its changes) can
/// therefore only widen it, never narrow it. Without a main base, `HEAD`
/// with the fallback finding (an error in CI).
pub fn integrity_base(root: &Utf8Path) -> anyhow::Result<Base> {
    let Some((main_rev, main)) = main_base(root)? else {
        return Ok(head_fallback());
    };
    let upstream = match integration_branch(root)? {
        Some(upstream) => merge_base_with(root, &upstream)?.map(|rev| (rev, upstream)),
        None => None,
    };
    let Some((upstream_rev, upstream)) = upstream else {
        return Ok(found(main_rev, BaseSource::Main(main)));
    };
    // Both are ancestors of `HEAD`; their merge-base is the older one when
    // one contains the other, and older than both otherwise. Unrelated
    // histories have none: the main base then stands, never the upstream's.
    let older = merge_base(root, main_rev.as_str(), upstream_rev.as_str())?.unwrap_or(main_rev);
    Ok(found(older, BaseSource::OlderOf { upstream, main }))
}

/// The merge-base of `HEAD` with the first of [`MAIN_BRANCHES`] that exists
/// and shares history with it.
fn main_base(root: &Utf8Path) -> anyhow::Result<Option<(GitRev, &'static str)>> {
    for main in MAIN_BRANCHES {
        if let Some(rev) = merge_base_with(root, main)? {
            return Ok(Some((rev, main)));
        }
    }
    Ok(None)
}

/// The merge-base of `HEAD` with `branch`: `None` when `branch` does not
/// exist or shares no history with `HEAD`; any other git failure is an error.
fn merge_base_with(root: &Utf8Path, branch: &str) -> anyhow::Result<Option<GitRev>> {
    let commit = format!("{branch}^{{commit}}");
    let exists = process::output_unless(
        process::git(root).args(["rev-parse", "--verify", "--quiet", &commit]),
        1,
    )?;
    if exists.is_none() {
        return Ok(None);
    }
    merge_base(root, "HEAD", branch)
}

/// `git merge-base a b`: `None` when they share no history (git exits 1).
fn merge_base(root: &Utf8Path, a: &str, b: &str) -> anyhow::Result<Option<GitRev>> {
    let sha = process::output_unless(process::git(root).args(["merge-base", a, b]), 1)?;
    Ok(sha.map(|sha| GitRev(sha.trim().to_owned())))
}

fn found(rev: GitRev, source: BaseSource) -> Base {
    Base {
        rev,
        source,
        fallback: None,
    }
}

fn head_fallback() -> Base {
    Base {
        rev: GitRev("HEAD".to_owned()),
        source: BaseSource::Head,
        fallback: Some(fallback_finding(std::env::var_os("CI").is_some())),
    }
}

/// The finding for comparing against `HEAD`, which hides every committed change.
fn fallback_finding(ci: bool) -> Finding {
    let message = format!(
        "no merge-base with the branch's upstream, {}; comparing expectations against HEAD, which misses committed growth (pass --base <rev>)",
        MAIN_BRANCHES.join(" or ")
    );
    if ci {
        Finding::error(".", Rule::BaseFallback, message)
    } else {
        Finding::warning(".", Rule::BaseFallback, message)
    }
}

/// Files with working-tree changes (staged, unstaged, untracked), relative to
/// `root`: the one parser of `git status --porcelain`.
pub fn changed_files(root: &Utf8Path) -> anyhow::Result<Vec<String>> {
    let status = git(root, &["status", "--porcelain=v1", "-uall", "--no-renames"])?;
    Ok(status
        .lines()
        .filter_map(|line| line.get(3..))
        .map(str::to_owned)
        .collect())
}

/// Runs `git` in `root` and returns its stdout ([`process::output`]).
pub(super) fn git(root: &Utf8Path, args: &[&str]) -> anyhow::Result<String> {
    process::output(process::git(root).args(args))
}

#[cfg(test)]
mod tests {
    use super::super::git_fixture::Repo;
    use super::{BaseSource, fallback_finding, integrity_base, selection_base};
    use crate::tidy::Severity;

    #[test]
    fn a_git_rev_cannot_be_an_option_or_two_arguments() {
        for bad in ["", "--output=x", "-p", "a b", "a\nb"] {
            assert!(bad.parse::<super::GitRev>().is_err(), "{bad:?}");
        }
        for good in ["HEAD", "HEAD~3", "origin/main", "a1b2c3"] {
            assert_eq!(good.parse::<super::GitRev>().unwrap().as_str(), good);
        }
    }

    #[test]
    fn the_bases_are_the_merge_base_with_main_without_an_upstream() {
        let repo = Repo::new("main");
        repo.write("a.txt", "1");
        let fork = repo.commit();
        repo.git(&["checkout", "-q", "-b", "feature"]);
        repo.write("a.txt", "2");
        repo.commit();
        for base in [selection_base(repo.root()), integrity_base(repo.root())] {
            let base = base.unwrap();
            assert_eq!((base.rev.to_string(), base.fallback), (fork.clone(), None));
            assert_eq!(base.source, BaseSource::Main("main"));
        }
    }

    #[test]
    fn selection_follows_the_upstream_and_integrity_takes_the_older_base() {
        let repo = Repo::new("main");
        repo.write("a.txt", "1");
        repo.commit();
        let main = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();
        repo.git(&["checkout", "-q", "-b", "m0"]);
        repo.write("a.txt", "2");
        let fork = repo.commit();
        repo.git(&["checkout", "-q", "-b", "task", "--track", "m0"]);
        repo.write("a.txt", "3");
        repo.commit();
        let base = selection_base(repo.root()).unwrap();
        assert_eq!(base.rev.to_string(), fork);
        assert_eq!(base.source, BaseSource::Upstream("m0".to_owned()));
        assert_eq!(
            base.to_string(),
            format!("{fork} (the merge-base with `m0`, this branch's upstream)")
        );
        let integrity = integrity_base(repo.root()).unwrap();
        assert_eq!(integrity.rev.to_string(), main);
        assert_eq!(
            integrity.source,
            BaseSource::OlderOf {
                upstream: "m0".to_owned(),
                main: "main"
            }
        );
    }

    #[test]
    fn the_main_base_prefers_origin_main() {
        let repo = Repo::new("main");
        repo.write("a.txt", "1");
        repo.commit();
        repo.git(&["checkout", "-q", "-b", "feature"]);
        repo.write("a.txt", "2");
        let remote = repo.commit();
        repo.git(&["update-ref", "refs/remotes/origin/main", &remote]);
        repo.write("a.txt", "3");
        repo.commit();
        assert_eq!(integrity_base(repo.root()).unwrap().rev.to_string(), remote);
    }

    #[test]
    fn the_bases_fall_back_to_head_with_a_finding() {
        let repo = Repo::new("trunk");
        repo.write("a.txt", "1");
        repo.commit();
        for base in [selection_base(repo.root()), integrity_base(repo.root())] {
            let base = base.unwrap();
            assert_eq!(base.rev.as_str(), "HEAD");
            assert_eq!(base.source, BaseSource::Head);
            assert!(base.fallback.is_some());
        }
        assert_eq!(fallback_finding(true).severity, Severity::Error);
        assert_eq!(fallback_finding(false).severity, Severity::Warning);
    }

    #[test]
    fn changed_files_lists_untracked_and_modified_files() {
        let repo = Repo::new("main");
        repo.write("a.txt", "1");
        repo.commit();
        assert_eq!(
            super::changed_files(repo.root()).unwrap(),
            Vec::<String>::new()
        );
        repo.write("a.txt", "2");
        repo.write("new.snap", "x");
        assert_eq!(
            super::changed_files(repo.root()).unwrap(),
            ["a.txt", "new.snap"]
        );
    }
}
