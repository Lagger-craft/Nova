//! Git for the right rail, the sidebar's Changes and Branches tabs and the
//! Git pane. Runs `git`; call everything here off the UI thread.
//!
//! The output parsers and their models are `gentle_core::git`. Here, the
//! parent runs `git` and finds the top level; `snapshot` builds the right
//! rail's change list, `changes` reads and acts on the work tree for the
//! Changes tab, `refs` lists and acts on the Branches tab's refs, `log`
//! reads the commits for the Git pane, `ops` runs the Git pane's actions,
//! `pr` opens pull requests with the GitHub CLI.

use std::path::{Path, PathBuf};
use std::process::Stdio;

mod changes;
mod log;
pub mod ops;
pub mod pr;
mod publish;
mod refs;
mod snapshot;

pub use changes::{
    commit, discard, last_commit_message, push, stage, stage_tracked, staged_diff, stash_count,
    stash_push, unstage, unstage_all, work_tree,
};
pub use gentle_core::git::log::{Commit, Graph};
pub use gentle_core::git::refs::{RefEntry, RefsSnapshot, Worktree};
pub use gentle_core::git::status::{
    ChangeGroup, EntryKind, GitSnapshot, StatusEntry, WorkTree, change_groups,
};
pub use log::{History, Scope, earlier, history, history_mode};
pub use publish::{PublishOp, PublishTarget};
pub use refs::{
    StashAction, add_worktree, checkout_remote, folder_contents, other_worktree_at, refs_snapshot,
    remove_worktree, stash, unlock_worktree,
};
pub use snapshot::snapshot;

fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    let mut command = crate::features::backend::git(cwd, &[]);
    command
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let out = command.output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The repository's top level for any path inside it.
pub fn toplevel(cwd: &Path) -> Option<PathBuf> {
    let top = git(cwd, &["rev-parse", "--show-toplevel"])?;
    let top = top.trim();
    (!top.is_empty()).then(|| crate::features::backend::host_path(cwd, top))
}

/// The last year's commit times (Unix seconds) on every ref, merges aside,
/// for the Git pane's activity strip.
pub fn activity(toplevel: &Path) -> Vec<i64> {
    use gentle_core::git::activity::{LOG_ARGS, WEEKS, parse_times};
    // A week of slack: the grid starts on a Sunday up to a week before.
    let since = format!("--since={} days ago", WEEKS * 7 + 7);
    let mut args = LOG_ARGS.to_vec();
    args.push(&since);
    git(toplevel, &args)
        .map(|raw| parse_times(&raw))
        .unwrap_or_default()
}

/// A git setting as the repository sees it (`user.email`, `github.user`).
pub fn config(toplevel: &Path, key: &str) -> Option<String> {
    git(toplevel, &["config", key])
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// The shortened path of the repository when `root` is a folder inside a
/// larger one (its top level is above it); `None` when `root` is the top level.
pub fn repository_path(root: &Path, toplevel: &Path) -> Option<String> {
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let home = dirs::home_dir();
    gentle_core::git::repo::nested_repository(
        &root.to_string_lossy(),
        &toplevel.to_string_lossy(),
        home.as_deref().map(|h| h.to_string_lossy()).as_deref(),
        cfg!(any(windows, target_os = "macos")),
    )
}

/// `path` for display, shortened with `~` under the home folder.
pub fn short_path(path: &Path) -> String {
    let home = dirs::home_dir();
    gentle_core::git::repo::shortened(
        &path.to_string_lossy(),
        home.as_deref().map(|h| h.to_string_lossy()).as_deref(),
        cfg!(any(windows, target_os = "macos")),
    )
}

/// Run `git` for its effect. The error is git's own message; credentials
/// are never prompted for (there is no terminal to answer).
pub fn run(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let mut command = crate::features::backend::git(cwd, &[("GIT_TERMINAL_PROMPT", "0")]);
    command.args(args).stdin(Stdio::null());
    let out = command.output().map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let message = if stderr.trim().is_empty() {
            stdout
        } else {
            stderr
        };
        Err(message.trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh repository under the temp folder, named after `test`, with one
    /// commit and three changes: `same.txt` rewritten with the same content
    /// and an older mtime (its index entry is stat-dirty, so a git command
    /// that refreshes the index rewrites `.git/index`), `edit.txt` edited
    /// (one line added, one replaced: 2 added, 1 removed) and `new.txt`
    /// untracked (one line). `None` without git.
    pub(super) fn stat_dirty_repo(test: &str) -> Option<PathBuf> {
        pi_rpc::command("git").arg("--version").output().ok()?;
        let dir = std::env::temp_dir().join(format!(
            "gs-git-{test}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let sh = |args: &[&str]| run(&dir, args).unwrap();
        sh(&["init", "-q", "-b", "main"]);
        sh(&["config", "user.email", "t@example.com"]);
        sh(&["config", "user.name", "T"]);
        sh(&["config", "commit.gpgsign", "false"]);
        let same = dir.join("same.txt");
        std::fs::write(&same, "one\n").unwrap();
        std::fs::write(dir.join("edit.txt"), "a\nb\n").unwrap();
        sh(&["add", "same.txt", "edit.txt"]);
        sh(&["commit", "-q", "-m", "first"]);
        std::fs::write(dir.join("edit.txt"), "a\nc\nd\n").unwrap();
        std::fs::write(dir.join("new.txt"), "x\n").unwrap();
        std::fs::write(&same, "one\n").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&same)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
            .unwrap();
        Some(dir)
    }

    /// The real git commands against a throwaway repository.
    #[test]
    fn smoke_against_temp_repo() {
        if pi_rpc::command("git").arg("--version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "gentle-git-smoke-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let sh = |args: &[&str]| run(&dir, args).unwrap();
        sh(&["init", "-q", "-b", "main"]);
        sh(&["config", "user.email", "t@example.com"]);
        sh(&["config", "user.name", "T"]);
        sh(&["config", "commit.gpgsign", "false"]);
        let top = toplevel(&dir).unwrap();

        // Before the first commit: no HEAD, nothing to unstage against.
        std::fs::write(dir.join("a file.txt"), "one\n").unwrap();
        let tree = work_tree(&top).unwrap();
        assert_eq!(tree.branch.head.as_deref(), Some("main"));
        assert_eq!(tree.branch.oid, None);
        assert_eq!(tree.entries[0].unstaged(), Some('?'));
        stage(&top, &["a file.txt".into()]).unwrap();
        assert_eq!(work_tree(&top).unwrap().entries[0].staged(), Some('A'));
        unstage_all(&top).unwrap();
        assert_eq!(work_tree(&top).unwrap().entries[0].unstaged(), Some('?'));
        stage(&top, &["a file.txt".into()]).unwrap();
        assert!(commit(&top, "", "", false).is_err());
        commit(&top, "feat: first", "Body line.", false).unwrap();
        assert_eq!(
            last_commit_message(&top),
            Some(("feat: first".into(), "Body line.".into()))
        );

        // The Unstaged group's "Stage all": tracked edits only, new files stay.
        std::fs::write(dir.join("a file.txt"), "edit\n").unwrap();
        std::fs::write(dir.join("loose.txt"), "x\n").unwrap();
        stage_tracked(&top).unwrap();
        let sides: Vec<_> = work_tree(&top)
            .unwrap()
            .entries
            .iter()
            .map(|e| (e.path.clone(), e.staged(), e.unstaged()))
            .collect();
        assert_eq!(
            sides,
            vec![
                ("a file.txt".to_string(), Some('M'), None),
                ("loose.txt".to_string(), None, Some('?')),
            ]
        );
        unstage_all(&top).unwrap();
        discard(&top, &work_tree(&top).unwrap().entries[0], false).unwrap();
        std::fs::remove_file(dir.join("loose.txt")).unwrap();
        assert!(work_tree(&top).unwrap().entries.is_empty());

        // Staged and unstaged halves of one file, then a rename.
        std::fs::write(dir.join("a file.txt"), "two\n").unwrap();
        stage(&top, &["a file.txt".into()]).unwrap();
        std::fs::write(dir.join("a file.txt"), "three\n").unwrap();
        let entry = work_tree(&top).unwrap().entries.remove(0);
        assert_eq!((entry.staged(), entry.unstaged()), (Some('M'), Some('M')));
        assert!(staged_diff(&top, 10_000).unwrap().contains("+two"));
        discard(&top, &entry, false).unwrap();
        let entry = work_tree(&top).unwrap().entries.remove(0);
        assert_eq!((entry.staged(), entry.unstaged()), (Some('M'), None));
        unstage(&top, &["a file.txt".into()]).unwrap();
        discard(&top, &work_tree(&top).unwrap().entries[0], false).unwrap();
        assert!(work_tree(&top).unwrap().entries.is_empty());
        sh(&["mv", "a file.txt", "b file.txt"]);
        let entry = work_tree(&top).unwrap().entries.remove(0);
        assert_eq!(entry.staged(), Some('R'));
        assert_eq!(entry.orig.as_deref(), Some("a file.txt"));
        discard(&top, &entry, true).unwrap();
        assert!(work_tree(&top).unwrap().entries.is_empty());
        commit(&top, "", "", true).unwrap();

        // Stash, refs and the footer numbers.
        std::fs::write(dir.join("new.txt"), "x\n").unwrap();
        stash_push(&top, "parked").unwrap();
        sh(&["branch", "feature/x"]);
        sh(&["tag", "v0.1"]);
        let refs = refs_snapshot(&top).unwrap();
        assert_eq!(refs.head.branch.as_deref(), Some("main"));
        assert_eq!(refs.head.upstream, None);
        assert_eq!(refs.head.commits, 1);
        assert!(!refs.head.dirty);
        assert_eq!(refs.branches.len(), 2);
        assert!(refs.branches.iter().any(|b| b.current && b.name == "main"));
        assert_eq!(refs.tags[0].name, "v0.1");
        assert_eq!(refs.stashes[0].message, "parked");
        assert!(refs.worktrees.is_empty());
        stash(&top, StashAction::Pop, &refs.stashes[0].name).unwrap();
        assert_eq!(work_tree(&top).unwrap().entries[0].path, "new.txt");
        assert!(push(&top).unwrap_err().contains("no remote"));
        stash_push(&top, "parked again").unwrap();

        // Worktrees: beside the repository, even when made from a linked one.
        let feature = add_worktree(&top, "feature/x", false).unwrap();
        let siblings = top.with_file_name(format!(
            "{}.worktrees",
            top.file_name().unwrap().to_string_lossy()
        ));
        assert_eq!(feature, siblings.join("feature-x"));
        let fix = add_worktree(&feature, "fix", true).unwrap();
        assert_eq!(fix, siblings.join("fix"));
        let refs = refs_snapshot(&top).unwrap();
        let listed = |refs: &RefsSnapshot| -> Vec<PathBuf> {
            let mut paths: Vec<PathBuf> = refs.worktrees.iter().map(|w| w.path.clone()).collect();
            paths.sort();
            paths
        };
        assert_eq!(listed(&refs), vec![feature.clone(), fix.clone()]);
        assert!(refs.worktrees.iter().all(|w| !w.main && !w.missing));
        assert!(refs.branches.iter().any(|b| b.name == "fix"));
        // From a linked worktree: the main one and the other linked one,
        // not itself; the main one's branch is checked out elsewhere.
        let linked = toplevel(&feature).unwrap();
        assert_eq!(linked, feature);
        let from_linked = refs_snapshot(&linked).unwrap();
        assert_eq!(listed(&from_linked), vec![top.clone(), fix.clone()]);
        let main = from_linked.worktrees.iter().find(|w| w.main).unwrap();
        assert_eq!(
            (main.path.as_path(), main.branch.as_deref()),
            (top.as_path(), Some("main"))
        );
        // A tab working in a worktree, or below it, other than the shown
        // one's; its own worktree and folders outside the repository are not.
        assert_eq!(
            other_worktree_at(&top, &feature.join("src")),
            Some(feature.clone())
        );
        assert_eq!(other_worktree_at(&top, &dir), None);
        assert_eq!(other_worktree_at(&top, &siblings), None);
        assert_eq!(other_worktree_at(&linked, &top), Some(top.clone()));
        assert_eq!(other_worktree_at(&linked, &feature), None);
        // Gentle Shell's review candidate views stay out, from either side.
        let view = gentle_core::git::refs::candidate_views(&top.join(".git")).join("0b1c");
        let view_arg = view.to_string_lossy().into_owned();
        sh(&["worktree", "add", "--detach", "--no-checkout", &view_arg]);
        assert_eq!(listed(&refs_snapshot(&top).unwrap()).len(), 2);
        assert_eq!(listed(&refs_snapshot(&linked).unwrap()).len(), 2);
        sh(&["worktree", "remove", "--force", &view_arg]);
        // A branch checked out elsewhere can't get a second worktree.
        assert!(add_worktree(&top, "fix", false).is_err());
        // Modified or untracked files keep a worktree, said without git's
        // `use --force`; ignored files go with it, its branch stays.
        std::fs::write(top.join(".git/info/exclude"), "*.log\n").unwrap();
        std::fs::write(fix.join("wip.txt"), "x\n").unwrap();
        std::fs::write(fix.join("debug.log"), "x\n").unwrap();
        let contents = folder_contents(&fix).unwrap();
        assert_eq!(
            (
                contents.modified,
                contents.untracked,
                contents.ignored.clone()
            ),
            (0, 1, vec!["debug.log".to_string()])
        );
        assert_eq!(remove_worktree(&top, &fix).unwrap_err(), contents.refusal());
        std::fs::remove_file(fix.join("wip.txt")).unwrap();
        assert!(!folder_contents(&fix).unwrap().blocks_removal());
        remove_worktree(&top, &fix).unwrap();
        assert!(!fix.exists());
        assert!(
            refs_snapshot(&top)
                .unwrap()
                .branches
                .iter()
                .any(|b| b.name == "fix")
        );
        // Folders deleted by hand: each is forgotten on its own, and a
        // locked one (never prunable) is missing until unlocked and forgotten.
        let gone = add_worktree(&top, "gone", true).unwrap();
        let usb = add_worktree(&top, "usb", true).unwrap();
        sh(&[
            "worktree",
            "lock",
            "--reason",
            "usb drive",
            &usb.to_string_lossy(),
        ]);
        for folder in [&feature, &gone, &usb] {
            std::fs::remove_dir_all(folder).unwrap();
        }
        let refs = refs_snapshot(&top).unwrap();
        let tree = |path: &Path| refs.worktrees.iter().find(|w| w.path == path).unwrap();
        assert!(tree(&feature).prunable && tree(&feature).missing);
        assert!(tree(&gone).prunable && tree(&gone).missing);
        let locked = tree(&usb);
        assert!(locked.missing && !locked.prunable);
        assert_eq!(locked.locked.as_deref(), Some("usb drive"));
        remove_worktree(&top, &gone).unwrap();
        assert_eq!(
            listed(&refs_snapshot(&top).unwrap()),
            vec![feature.clone(), usb.clone()]
        );
        assert!(remove_worktree(&top, &usb).is_err());
        unlock_worktree(&top, &usb).unwrap();
        let refs = refs_snapshot(&top).unwrap();
        let unlocked = refs.worktrees.iter().find(|w| w.path == usb).unwrap();
        assert!(unlocked.locked.is_none() && unlocked.missing);
        remove_worktree(&top, &usb).unwrap();
        remove_worktree(&top, &feature).unwrap();
        assert!(refs_snapshot(&top).unwrap().worktrees.is_empty());

        let _ = std::fs::remove_dir_all(&siblings);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
