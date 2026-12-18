//! The integration branch a branch merges into, as git records it: the
//! branch's upstream (`git branch --set-upstream-to=<integration branch>`).

use camino::Utf8Path;

use super::merge_base::git;

/// The upstream of the checked-out branch, when it is an integration branch:
/// `None` on a detached `HEAD`, without an upstream, or when the upstream is
/// the branch's own push target (`origin/<same name>`), which holds the
/// branch's own commits rather than the base it merges into.
pub(super) fn integration_branch(root: &Utf8Path) -> anyhow::Result<Option<String>> {
    // Both commands print nothing (and succeed) when there is no branch or
    // no upstream, so a failure here is a real git error.
    let branch = git(root, &["branch", "--show-current"])?;
    let branch = branch.trim();
    if branch.is_empty() {
        return Ok(None);
    }
    let local = format!("refs/heads/{branch}");
    let upstream = git(
        root,
        &[
            "for-each-ref",
            "--format=%(upstream:short)%00%(upstream:remoteref)",
            &local,
        ],
    )?;
    let Some((short, remote_ref)) = upstream.trim_end().split_once('\0') else {
        return Ok(None);
    };
    let pushes_to_itself = remote_ref == local;
    Ok((!short.is_empty() && !pushes_to_itself).then(|| short.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::integration_branch;
    use crate::tidy::git_fixture::Repo;

    fn task_branch_from(base: &str) -> Repo {
        let repo = Repo::new("main");
        repo.write("a.txt", "1");
        repo.commit();
        repo.git(&["checkout", "-q", "-b", base]);
        repo.write("a.txt", "2");
        repo.commit();
        repo.git(&["checkout", "-q", "-b", "task"]);
        repo
    }

    #[test]
    fn the_upstream_of_the_branch_is_its_integration_branch() {
        let repo = task_branch_from("m0");
        repo.git(&["branch", "--set-upstream-to=m0"]);
        assert_eq!(
            integration_branch(repo.root()).unwrap().as_deref(),
            Some("m0")
        );
    }

    #[test]
    fn no_upstream_or_a_detached_head_names_none() {
        let repo = task_branch_from("m0");
        assert_eq!(integration_branch(repo.root()).unwrap(), None);
        repo.git(&["checkout", "-q", "--detach"]);
        assert_eq!(integration_branch(repo.root()).unwrap(), None);
    }

    #[test]
    fn an_upstream_of_the_same_name_is_the_push_target_not_the_base() {
        let repo = task_branch_from("m0");
        let head = repo.git(&["rev-parse", "HEAD"]);
        repo.git(&["update-ref", "refs/remotes/origin/task", head.trim()]);
        repo.git(&["config", "branch.task.remote", "origin"]);
        repo.git(&["config", "branch.task.merge", "refs/heads/task"]);
        assert_eq!(integration_branch(repo.root()).unwrap(), None);
    }
}
