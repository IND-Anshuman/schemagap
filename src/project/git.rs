//! Finds the old release and makes a temporary copy of it. Never changes the working folder.
use crate::cleanup::{self, Task};
use crate::container::output;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = output(Command::new("git").arg("-C").arg(dir).args(args))?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

pub fn commit(dir: &Path, reference: &str) -> Result<String> {
    git(dir, &["rev-parse", "--verify", "--quiet", "--end-of-options", &format!("{reference}^{{commit}}")])
        .ok()
        .with_context(|| format!("Git does not know {reference:?}{}", if is_shallow(dir) { SHALLOW } else { "" }))
}

const SHALLOW: &str = ". This is a shallow clone, which leaves out old commits. Run `git fetch --unshallow --tags`, or set `fetch-depth: 0` for actions/checkout";

fn is_shallow(dir: &Path) -> bool {
    git(dir, &["rev-parse", "--is-shallow-repository"]).is_ok_and(|s| s == "true")
}

/// `v1.10.0` -> `[1, 10, 0]`. Test versions such as `1.1.0-rc.1` are not releases.
fn version(tag: &str) -> Option<Vec<u64>> {
    let parts: Option<Vec<u64>> = tag.strip_prefix('v').unwrap_or(tag).split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|p| p.len() > 1)
}

/// Name and commit of what is checked out, for a baseline of the current release.
pub fn describe(dir: &Path) -> (String, String) {
    let ask = |args: &[&str]| git(dir, args).unwrap_or_else(|_| "unknown".into());
    (ask(&["describe", "--tags", "--always"]), ask(&["rev-parse", "HEAD"]))
}

/// Path of `dir` inside its repository. Empty for the top folder.
pub fn folder_in_repository(dir: &Path) -> Result<String> {
    git(dir, &["rev-parse", "--show-prefix"])
}

/// Paths of all files in the repository, from its top folder.
pub fn files(dir: &Path) -> Result<Vec<String>> {
    Ok(git(dir, &["-c", "core.quotepath=off", "ls-files", "--full-name", ":/"])?.lines().map(String::from).collect())
}

/// Newest version tag before the current commit, for example `v1.4.0` or `1.4.0`.
pub fn previous_release(dir: &Path) -> Result<String> {
    if is_shallow(dir) {
        bail!("cannot look for the previous release{SHALLOW}");
    }
    let here = git(dir, &["tag", "--points-at", "HEAD"])?;
    let tags = git(dir, &["tag", "--merged", "HEAD"])?;
    let newest = tags.lines().filter(|t| !here.lines().any(|h| h == *t)).filter_map(|t| Some((version(t)?, t))).max();
    newest.map(|(_, t)| t.to_string()).context("found no version tag, such as v1.2.0, before this commit. Name the old release yourself: --old COMMIT_OR_TAG")
}

#[derive(Debug)]
pub struct Worktree {
    pub path: PathBuf,
    _cleanup: cleanup::Guard,
}

/// A copy of `reference` in a temporary folder. It is removed when the value is dropped.
pub fn worktree(dir: &Path, reference: &str) -> Result<Worktree> {
    let commit = commit(dir, reference)?;
    let path = tempfile::Builder::new().prefix(PREFIX).tempdir()?.keep();
    let guard = cleanup::later(Task::Worktree { repo: dir.to_path_buf(), path: path.clone() });
    git(dir, &["worktree", "add", "--quiet", "--detach", &path.to_string_lossy(), &commit])?;
    Ok(Worktree { path, _cleanup: guard })
}

const PREFIX: &str = "schemagap-";

/// Removes copies left by earlier runs that were killed. Returns how many.
pub fn remove_leftovers(dir: &Path) -> Result<usize> {
    let list = git(dir, &["worktree", "list", "--porcelain"])?;
    let paths = list.lines().filter_map(|l| l.strip_prefix("worktree ")).map(PathBuf::from);
    let ours: Vec<PathBuf> = paths.filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(PREFIX)) && p.parent().is_some_and(same_as_temp)).collect();
    let guards: Vec<_> = ours.iter().map(|p| cleanup::later(Task::Worktree { repo: dir.to_path_buf(), path: p.clone() })).collect();
    Ok(guards.len())
}

/// Only copies in the temporary folder are ours. A project may itself be called `schemagap-something`.
fn same_as_temp(p: &Path) -> bool {
    matches!((p.canonicalize(), std::env::temp_dir().canonicalize()), (Ok(a), Ok(b)) if a == b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@example.com"]).args(args).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }

    fn repo(tags: &[&str]) -> tempfile::TempDir {
        let d = tempfile::Builder::new().prefix("with space ").tempdir().unwrap();
        git(d.path(), &["init", "-q"]);
        for t in tags {
            std::fs::write(d.path().join("version.txt"), t).unwrap();
            git(d.path(), &["add", "."]);
            git(d.path(), &["commit", "-qm", t]);
            git(d.path(), &["tag", t]);
        }
        d
    }

    #[test]
    fn picks_the_newest_version_before_this_commit() {
        let d = repo(&["v1.9.0", "v1.10.0", "nightly", "v2.0.0"]);
        assert_eq!(previous_release(d.path()).unwrap(), "v1.10.0"); // v2.0.0 is this commit
        git(d.path(), &["commit", "-qm", "more", "--allow-empty"]);
        assert_eq!(previous_release(d.path()).unwrap(), "v2.0.0");
    }

    #[test]
    fn skips_test_versions_and_accepts_tags_without_v() {
        let d = repo(&["1.0.0", "1.1.0-rc.1", "end"]);
        assert_eq!(previous_release(d.path()).unwrap(), "1.0.0");
    }

    #[test]
    fn no_tags_says_what_to_do() {
        let d = repo(&["start"]);
        assert!(previous_release(d.path()).unwrap_err().to_string().contains("--old"));
    }

    #[test]
    fn a_shallow_copy_says_how_to_fix_it() {
        let d = repo(&["v1.0.0", "v1.1.0"]);
        let clone = tempfile::tempdir().unwrap();
        let url = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, d.path().display().to_string().replace('\\', "/"));
        git(clone.path(), &["clone", "-q", "--depth", "1", "--no-tags", &url, "c"]);
        let e = previous_release(&clone.path().join("c")).unwrap_err().to_string();
        assert!(e.contains("fetch-depth: 0") && e.contains("--unshallow"), "{e}");
    }

    #[test]
    fn a_worktree_has_the_old_files_and_goes_away() {
        let d = repo(&["v1.0.0", "v2.0.0"]);
        let w = worktree(d.path(), "v1.0.0").unwrap();
        let path = w.path.clone();
        assert_eq!(std::fs::read_to_string(path.join("version.txt")).unwrap(), "v1.0.0");
        assert_eq!(std::fs::read_to_string(d.path().join("version.txt")).unwrap(), "v2.0.0");
        drop(w);
        assert!(!path.exists());
        let list = Command::new("git").arg("-C").arg(d.path()).args(["worktree", "list"]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&list.stdout).lines().count(), 1);
    }

    #[test]
    fn leftovers_are_removed_but_other_worktrees_stay() {
        let d = repo(&["v1.0.0"]);
        let left = worktree(d.path(), "v1.0.0").unwrap();
        let theirs = tempfile::tempdir().unwrap();
        let other = theirs.path().join("schemagap-mine");
        git(d.path(), &["worktree", "add", "-q", "--detach", &other.to_string_lossy()]);
        assert_eq!(remove_leftovers(d.path()).unwrap(), 1);
        assert!(!left.path.exists() && other.exists());
    }

    #[test]
    fn an_unknown_release_is_an_error() {
        assert!(worktree(repo(&["v1.0.0"]).path(), "v9").unwrap_err().to_string().contains("v9"));
    }
}
