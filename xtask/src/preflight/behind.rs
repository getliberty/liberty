//! How far `HEAD` is behind its integration base: commits on the base that
//! the branch does not contain. A branch must hold the base's tip before it
//! is merged ("branch must be up to date"), so `ready --base` fails above 0.

use camino::Utf8Path;

use crate::process;
use crate::tidy::GitRev;

/// `HEAD` lacks `commits` commits of `base`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Behind {
    pub base: GitRev,
    pub commits: u32,
}

impl Behind {
    /// Fails when the branch lacks any commit of the base, naming the merge
    /// that fixes it.
    pub fn ensure_up_to_date(&self) -> anyhow::Result<()> {
        anyhow::ensure!(self.commits == 0, "{self}");
        Ok(())
    }
}

impl std::fmt::Display for Behind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { base, commits } = self;
        if *commits == 0 {
            return write!(f, "this branch contains the tip of `{base}`");
        }
        write!(
            f,
            "this branch is {commits} commit(s) behind `{base}`; run `git merge {base}`, \
             resolve any conflicts, then re-run"
        )
    }
}

/// How many commits of `base` the `HEAD` of `root` lacks.
pub fn behind(root: &Utf8Path, base: &GitRev) -> anyhow::Result<Behind> {
    let range = format!("HEAD..{base}");
    let count = process::output(process::git(root).args(["rev-list", "--count", &range, "--"]))?;
    let commits = count.trim().parse().map_err(|error| {
        anyhow::anyhow!(
            "`git rev-list --count {range}` printed `{}`: {error}",
            count.trim()
        )
    })?;
    Ok(Behind {
        base: base.clone(),
        commits,
    })
}

#[cfg(test)]
mod tests {
    use super::behind;
    use crate::tidy::git_fixture::Repo;

    #[test]
    fn a_branch_missing_base_commits_is_behind_and_names_the_merge() {
        let repo = Repo::new("main");
        repo.write("a.txt", "one\n");
        repo.commit();
        repo.git(&["branch", "task"]);
        repo.write("a.txt", "two\n");
        repo.commit();
        repo.write("a.txt", "three\n");
        repo.commit();
        repo.git(&["checkout", "-q", "task"]);
        let state = behind(repo.root(), &"main".parse().unwrap()).unwrap();
        assert_eq!(state.commits, 2);
        let error = state.ensure_up_to_date().unwrap_err().to_string();
        assert!(error.contains("2 commit(s) behind `main`"), "{error}");
        assert!(error.contains("`git merge main`"), "{error}");
    }

    #[test]
    fn a_branch_holding_the_base_tip_is_up_to_date() {
        let repo = Repo::new("main");
        repo.write("a.txt", "one\n");
        repo.commit();
        repo.git(&["checkout", "-q", "-b", "task"]);
        repo.write("b.txt", "mine\n");
        repo.commit();
        let state = behind(repo.root(), &"main".parse().unwrap()).unwrap();
        assert_eq!(state.commits, 0);
        state.ensure_up_to_date().unwrap();
    }
}
