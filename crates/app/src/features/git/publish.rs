//! The publish actions that ask first: push, pull and commit+push. A plain
//! local commit never asks.

use gentle_core::git::ops::PullMode;

/// A git action that publishes work or brings remote work in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishOp {
    /// `git push`: uploads the current branch, publishing it when it has no
    /// upstream.
    Push,
    /// `git pull`: brings the upstream into the current branch.
    Pull,
    /// Commit, then push, from the Changes tab.
    CommitPush,
}

/// What the view knows about the branch and remote the action touches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PublishTarget<'a> {
    /// The current branch; `None` on a detached HEAD.
    pub branch: Option<&'a str>,
    /// The upstream or remote, e.g. `origin/main` or `origin`.
    pub remote: Option<&'a str>,
    /// The work tree has uncommitted changes.
    pub dirty: bool,
    /// How a pull integrates the upstream.
    pub pull_mode: PullMode,
}

/// The dialog's copy, already in the interface language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirmation {
    pub title: String,
    pub description: String,
    pub ok: String,
    /// Only a pull over a dirty work tree can lose work: it alone uses Danger.
    pub danger: bool,
}

impl PublishOp {
    /// Every publish action asks before running.
    pub const fn requires_confirmation(self) -> bool {
        true
    }

    /// The dialog for running `self` against `target`; `text` reads a locale
    /// key in the interface language.
    pub fn confirmation(
        self,
        target: PublishTarget<'_>,
        text: &dyn Fn(&'static str) -> String,
    ) -> Confirmation {
        let branch = target.branch.unwrap_or("HEAD");
        let (title, description, ok_key) = match self {
            PublishOp::Push => (
                title_with(
                    text,
                    "git.confirm.push_title",
                    "git.confirm.push_title_branch",
                    branch,
                    target.remote,
                ),
                text("git.confirm.push_why"),
                "git.confirm.push_ok",
            ),
            PublishOp::CommitPush => (
                title_with(
                    text,
                    "git.confirm.commit_push_title",
                    "git.confirm.commit_push_title_branch",
                    branch,
                    target.remote,
                ),
                text("git.confirm.commit_push_why"),
                "git.confirm.commit_push_ok",
            ),
            PublishOp::Pull => {
                let title = match target.remote {
                    Some(remote) => fill(
                        &text("git.confirm.pull_title"),
                        &[("{remote}", remote), ("{branch}", branch)],
                    ),
                    None => fill(
                        &text("git.confirm.pull_title_branch"),
                        &[("{branch}", branch)],
                    ),
                };
                let mode = text(target.pull_mode.label_key());
                let mut description = fill(&text("git.confirm.pull_why"), &[("{mode}", &mode)]);
                if target.dirty {
                    description.push(' ');
                    description.push_str(&text("git.confirm.pull_dirty_why"));
                }
                (title, description, "git.confirm.pull_ok")
            }
        };
        Confirmation {
            title,
            description,
            ok: text(ok_key),
            danger: self == PublishOp::Pull && target.dirty,
        }
    }
}

/// A title naming the branch and the remote when known, else the branch only.
fn title_with(
    text: &dyn Fn(&'static str) -> String,
    both_key: &'static str,
    branch_key: &'static str,
    branch: &str,
    remote: Option<&str>,
) -> String {
    match remote {
        Some(remote) => fill(
            &text(both_key),
            &[("{branch}", branch), ("{remote}", remote)],
        ),
        None => fill(&text(branch_key), &[("{branch}", branch)]),
    }
}

fn fill(template: &str, slots: &[(&str, &str)]) -> String {
    let mut out = template.to_string();
    for (slot, value) in slots {
        out = out.replace(slot, value);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use gentle_core::locale::Catalog;

    fn text_in(language: &'static str) -> impl Fn(&'static str) -> String {
        let catalog = Catalog::builtin();
        move |key| catalog.text(language, key).to_string()
    }

    fn target<'a>(branch: Option<&'a str>, remote: Option<&'a str>) -> PublishTarget<'a> {
        PublishTarget {
            branch,
            remote,
            ..Default::default()
        }
    }

    #[test]
    fn every_publish_action_asks_first() {
        for op in [PublishOp::Push, PublishOp::Pull, PublishOp::CommitPush] {
            assert!(op.requires_confirmation(), "{op:?} must ask first");
        }
    }

    #[test]
    fn pushing_names_the_branch_and_remote_and_is_not_dangerous() {
        for language in ["en", "es"] {
            let confirm = PublishOp::Push.confirmation(
                PublishTarget {
                    dirty: true,
                    ..target(Some("main"), Some("origin/main"))
                },
                &text_in(language),
            );
            assert!(!confirm.danger, "a push is not destructive");
            assert!(confirm.title.contains("main"), "{}", confirm.title);
            assert!(confirm.title.contains("origin/main"), "{}", confirm.title);
            assert!(!confirm.title.contains('{'), "{}", confirm.title);
            assert!(
                !confirm.description.contains('{'),
                "{}",
                confirm.description
            );
            assert!(!confirm.ok.is_empty());
            assert!(!confirm.ok.contains('{'), "{}", confirm.ok);
        }
    }

    #[test]
    fn commit_and_push_names_the_branch_and_remote() {
        let confirm = PublishOp::CommitPush
            .confirmation(target(Some("main"), Some("origin/main")), &text_in("en"));
        assert!(!confirm.danger);
        assert!(confirm.title.contains("main"), "{}", confirm.title);
        assert!(confirm.title.contains("origin/main"), "{}", confirm.title);
        assert!(!confirm.title.contains('{'), "{}", confirm.title);
        assert!(
            !confirm.description.contains('{'),
            "{}",
            confirm.description
        );
    }

    #[test]
    fn only_a_pull_over_a_dirty_work_tree_is_dangerous() {
        let clean = PublishOp::Pull.confirmation(
            PublishTarget {
                pull_mode: PullMode::Rebase,
                ..target(Some("main"), Some("origin/main"))
            },
            &text_in("en"),
        );
        assert!(!clean.danger, "a clean pull is not destructive");
        assert!(clean.title.contains("origin/main"), "{}", clean.title);
        assert!(clean.title.contains("main"), "{}", clean.title);
        assert!(
            clean.description.contains("Rebase"),
            "the pull mode is named: {}",
            clean.description
        );
        assert!(!clean.description.contains('{'), "{}", clean.description);

        let dirty = PublishOp::Pull.confirmation(
            PublishTarget {
                dirty: true,
                ..target(Some("main"), Some("origin/main"))
            },
            &text_in("en"),
        );
        assert!(dirty.danger, "a pull over uncommitted work asks in danger");
        assert_ne!(dirty.description, clean.description);
        assert!(
            dirty.description.to_lowercase().contains("uncommitted"),
            "the dirty tree is explained: {}",
            dirty.description
        );
    }

    #[test]
    fn missing_branch_and_remote_fall_back_to_head_and_the_branch_only_title() {
        for op in [PublishOp::Push, PublishOp::Pull, PublishOp::CommitPush] {
            let detached = op.confirmation(target(None, None), &text_in("en"));
            assert!(
                detached.title.contains("HEAD"),
                "{:?}: {}",
                op,
                detached.title
            );
            assert!(!detached.title.contains('{'), "{}", detached.title);

            let remote_only = op.confirmation(target(Some("main"), None), &text_in("en"));
            assert!(
                remote_only.title.contains("main"),
                "{:?}: {}",
                op,
                remote_only.title
            );
            assert!(!remote_only.title.contains('{'), "{}", remote_only.title);
        }
    }
}
