//! The Git pane's actions: running one off the UI thread, the inline prompt
//! for a name or a message, and the confirmations before what can't be
//! undone.

use std::path::Path;

use gentle_core::git::ops::{InProgress, PullMode, ResetMode, explain_prompt, replace_subject};
use gentle_core::git::pr::{PrRequest, confirmation, default_title, error_text};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Sizable as _, v_flex};
use gpui_kit::*;

use super::{HistoryView, Outcome};
use crate::features::git;
use crate::shared::language;
use crate::shared::pane::{AskAgent, OpenCommitDiff, OpenTerminalAt};
use crate::shared::ui;

/// What the inline prompt asks for.
#[derive(Clone)]
pub(super) enum Ask {
    /// A new branch at `at` (a hash, or `HEAD`), switched to when `checkout`.
    Branch { at: String, label: String },
    /// A new tag at `at`, annotated when the second field has a message.
    Tag { at: String, label: String },
    /// A stash of every change, with an optional message.
    Stash,
    /// A new remote: name and URL.
    Remote,
    /// HEAD's new message.
    Reword,
}

impl Ask {
    pub(super) fn title(&self, cx: &App) -> String {
        match self {
            Ask::Branch { label, .. } => format!(
                "{} {label}",
                language::text(cx, "history.prompt.new_branch_prefix")
            ),
            Ask::Tag { label, .. } => format!(
                "{} {label}",
                language::text(cx, "history.prompt.new_tag_prefix")
            ),
            Ask::Stash => language::text(cx, "history.prompt.stash"),
            Ask::Remote => language::text(cx, "history.prompt.remote"),
            Ask::Reword => language::text(cx, "history.prompt.reword"),
        }
    }

    /// The text key of the button that submits it.
    pub(super) fn confirm_key(&self) -> &'static str {
        match self {
            Ask::Branch { .. } | Ask::Tag { .. } => "history.prompt.create",
            Ask::Stash => "history.prompt.stash_ok",
            Ask::Remote => "history.prompt.add",
            Ask::Reword => "history.prompt.save",
        }
    }
}

/// The inline prompt under the toolbar: one or two fields.
pub(super) struct Prompt {
    pub ask: Ask,
    pub first: Entity<InputState>,
    pub second: Option<Entity<InputState>>,
    _subscriptions: Vec<Subscription>,
}

impl HistoryView {
    /// Run `job` in the repository off the UI thread, saying `doing` in the
    /// footer meanwhile and `done` after, then read the history again.
    /// `doing` is a text key; the footer translates it.
    pub(super) fn run_op(
        &mut self,
        doing: &'static str,
        done: impl Into<String>,
        job: impl FnOnce(&Path) -> Result<(), String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        let top = self.toplevel.clone();
        let done = done.into();
        self.busy = Some(doing);
        self.outcome = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { job(&top) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                this.outcome = Some(match result {
                    Ok(()) => Outcome::Done(done),
                    Err(error) => Outcome::Failed(error),
                });
                this.reload(cx);
            });
        })
        .detach();
    }

    pub(super) fn fetch(&mut self, cx: &mut Context<Self>) {
        self.run_op(
            "history.op.fetching",
            language::text(cx, "history.op.fetched"),
            git::ops::fetch_all,
            cx,
        );
    }

    pub(super) fn pull(&mut self, cx: &mut Context<Self>) {
        let mode = self.pull_mode;
        self.run_op(
            "history.op.pulling",
            language::text(cx, "history.op.pulled"),
            move |top| git::ops::pull(top, mode),
            cx,
        );
    }

    pub(super) fn set_pull_mode(&mut self, mode: PullMode, cx: &mut Context<Self>) {
        self.pull_mode = mode;
        cx.notify();
    }

    /// Pull asks first; a dirty work tree uses the danger variant.
    pub(super) fn confirm_pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let Some((branch, remote, dirty)) = self.read().map(|h| {
            (
                h.current.clone(),
                h.upstream.as_ref().map(|(upstream, ..)| upstream.clone()),
                h.dirty,
            )
        }) else {
            return;
        };
        let target = git::PublishTarget {
            branch: branch.as_deref(),
            remote: remote.as_deref(),
            dirty,
            pull_mode: self.pull_mode,
        };
        self.confirm_publish(git::PublishOp::Pull, target, Self::pull, window, cx);
    }

    pub(super) fn push(&mut self, cx: &mut Context<Self>) {
        self.run_op(
            "history.op.pushing",
            language::text(cx, "history.op.pushed"),
            git::push,
            cx,
        );
    }

    /// Push asks first; it names the branch and the upstream (or remote).
    pub(super) fn confirm_push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let Some(branch) = self.read().map(|h| h.current.clone()) else {
            return;
        };
        let remote = self
            .read()
            .and_then(|h| h.upstream.as_ref().map(|(upstream, ..)| upstream.clone()))
            .or_else(|| self.default_remote());
        let target = git::PublishTarget {
            branch: branch.as_deref(),
            remote: remote.as_deref(),
            ..Default::default()
        };
        self.confirm_publish(git::PublishOp::Push, target, Self::push, window, cx);
    }

    /// The publish dialog: the same alert as the destructive ones, with Danger
    /// only where the action is irreversible.
    fn confirm_publish(
        &mut self,
        op: git::PublishOp,
        target: git::PublishTarget<'_>,
        run: fn(&mut Self, &mut Context<Self>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !op.requires_confirmation() {
            run(self, cx);
            return;
        }
        let confirm = op.confirmation(target, &|key| language::text(cx, key));
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            let alert = alert
                .title(confirm.title.clone())
                .description(confirm.description.clone())
                .ok_text(confirm.ok.clone())
                .show_cancel(true);
            let alert = if confirm.danger {
                alert.ok_variant(ButtonVariant::Danger)
            } else {
                alert.ok_variant(ButtonVariant::Info)
            };
            alert.on_ok(move |_, _, cx| {
                let _ = this.update(cx, run);
                true
            })
        });
    }

    /// The pull request dialog: base branch, title and optional body, and the
    /// T4 confirmation before `gh pr create` runs. Without `gh` a one-line
    /// notice says how to install it; a branch not on GitHub yet offers the
    /// existing confirmed push first.
    pub(super) fn create_pr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let gh = self.gh;
        let Some(read) = self.read().map(|history| {
            (
                history.github.clone(),
                history.current.clone(),
                history.pushed,
                history.base_branch.clone(),
                history.head_subject.clone(),
            )
        }) else {
            return;
        };
        let (github, branch, pushed, base_branch, head_subject) = read;
        let Some(repo) = github else {
            self.outcome = Some(Outcome::Failed(language::text(
                cx,
                "git.pr.error.no_remote",
            )));
            cx.notify();
            return;
        };
        let Some(branch) = branch else {
            self.outcome = Some(Outcome::Failed(language::text(
                cx,
                "git.pr.error.no_branch",
            )));
            cx.notify();
            return;
        };
        if !gh {
            self.outcome = Some(Outcome::Failed(language::text(cx, "git.pr.gh_missing")));
            cx.notify();
            return;
        }
        if !pushed {
            // The branch has to be on GitHub before a pull request can point
            // at it: offer the existing confirmed push first.
            self.confirm_push(window, cx);
            return;
        }
        let title_default = default_title(&branch, head_subject.as_deref());
        let base = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(language::text(cx, "git.pr.field.base"))
                .default_value(base_branch.clone())
        });
        let title = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(language::text(cx, "git.pr.field.title"))
                .default_value(title_default)
        });
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .placeholder(language::text(cx, "git.pr.field.body"))
        });
        let confirm = confirmation(&base_branch, &branch, Some(&repo), &|key| {
            language::text(cx, key)
        });
        let this = cx.entity().downgrade();
        let head = branch.clone();
        let first = std::cell::Cell::new(true);
        window.open_alert_dialog(cx, move |alert, window, cx| {
            if first.replace(false) {
                base.update(cx, |state, cx| state.focus(window, cx));
            }
            let (base, title, body) = (base.clone(), title.clone(), body.clone());
            let (this, head) = (this.clone(), head.clone());
            let labelled = |label: String, field: AnyElement| {
                v_flex()
                    .gap_1()
                    .child(div().text_xs().text_color(ui::muted()).child(label))
                    .child(field)
            };
            alert
                .title(confirm.title.clone())
                .description(confirm.description.clone())
                .child(
                    v_flex()
                        .pt_2()
                        .gap_2()
                        .child(labelled(
                            language::text(cx, "git.pr.field.base"),
                            ui::field()
                                .h(rems(28. / 16.))
                                .child(
                                    div()
                                        .flex_1()
                                        .child(Input::new(&base).appearance(false).small()),
                                )
                                .into_any_element(),
                        ))
                        .child(labelled(
                            language::text(cx, "git.pr.field.title"),
                            ui::field()
                                .h(rems(28. / 16.))
                                .child(
                                    div()
                                        .flex_1()
                                        .child(Input::new(&title).appearance(false).small()),
                                )
                                .into_any_element(),
                        ))
                        .child(labelled(
                            language::text(cx, "git.pr.field.body"),
                            ui::field()
                                .child(Textarea::new(&body).appearance(false).small())
                                .into_any_element(),
                        )),
                )
                .ok_text(confirm.ok.clone())
                .ok_variant(ButtonVariant::Info)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let request = PrRequest {
                        base: base.read(cx).value().trim().to_string(),
                        head: head.clone(),
                        title: title.read(cx).value().trim().to_string(),
                        body: body.read(cx).value().trim().to_string(),
                    };
                    if let Some(key) = request.missing() {
                        let _ = this.update(cx, |this, cx| {
                            this.outcome = Some(Outcome::Failed(language::text(cx, key)));
                            cx.notify();
                        });
                        return false;
                    }
                    let _ = this.update(cx, |this, cx| this.run_pr(request, cx));
                    true
                })
        });
    }

    /// Run `gh pr create` off the UI thread; the footer reports the pull
    /// request URL, or why it wasn't created.
    fn run_pr(&mut self, request: PrRequest, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let top = self.toplevel.clone();
        self.busy = Some("git.pr.creating");
        self.outcome = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { git::pr::create(&top, &request) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                this.outcome = Some(match result {
                    Ok(url) => {
                        Outcome::Done(format!("{}: {url}", language::text(cx, "git.pr.created")))
                    }
                    Err(raw) => Outcome::Failed(error_text(&raw, &|key| language::text(cx, key))),
                });
                this.reload(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn switch(&mut self, branch: String, cx: &mut Context<Self>) {
        let done = format!(
            "{} {branch}",
            language::text(cx, "history.op.switched_prefix")
        );
        self.run_op(
            "history.op.switching",
            done,
            move |top| git::ops::switch(top, &branch),
            cx,
        );
    }

    pub(super) fn checkout_detached(&mut self, hash: String, cx: &mut Context<Self>) {
        let done = format!(
            "{} {}",
            language::text(cx, "history.op.checked_out_prefix"),
            short(&hash)
        );
        self.run_op(
            "history.op.checking_out",
            done,
            move |top| git::ops::checkout_detached(top, &hash),
            cx,
        );
    }

    pub(super) fn cherry_pick(&mut self, hash: String, merge: bool, cx: &mut Context<Self>) {
        let done = format!(
            "{} {}",
            language::text(cx, "history.op.cherry_picked_prefix"),
            short(&hash)
        );
        self.run_op(
            "history.op.cherry_picking",
            done,
            move |top| git::ops::cherry_pick(top, &hash, merge),
            cx,
        );
    }

    pub(super) fn revert(&mut self, hash: String, merge: bool, cx: &mut Context<Self>) {
        let done = format!(
            "{} {}",
            language::text(cx, "history.op.reverted_prefix"),
            short(&hash)
        );
        self.run_op(
            "history.op.reverting",
            done,
            move |top| git::ops::revert(top, &hash, merge),
            cx,
        );
    }

    pub(super) fn reset(&mut self, hash: String, mode: ResetMode, cx: &mut Context<Self>) {
        let done = format!(
            "{} {}",
            language::text(cx, "history.op.reset_to_prefix"),
            short(&hash)
        );
        self.run_op(
            "history.op.resetting",
            done,
            move |top| git::ops::reset(top, &hash, mode),
            cx,
        );
    }

    /// Reset that drops uncommitted work asks first.
    pub(super) fn confirm_reset_discard(
        &mut self,
        hash: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let branch = self
            .read()
            .and_then(|h| h.current.clone())
            .unwrap_or_else(|| "HEAD".into());
        let this = cx.entity().downgrade();
        let title = format!(
            "{} {branch} {} {}?",
            language::text(cx, "history.confirm.reset_title_prefix"),
            language::text(cx, "history.confirm.reset_title_mid"),
            short(&hash)
        );
        let why = language::text(cx, "history.confirm.reset_why");
        let ok = language::text(cx, "history.confirm.reset_ok");
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, hash) = (this.clone(), hash.clone());
            alert
                .title(title.clone())
                .description(why.clone())
                .ok_text(ok.clone())
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let hash = hash.clone();
                    let _ = this.update(cx, |this, cx| {
                        this.reset(hash, ResetMode::DiscardChanges, cx)
                    });
                    true
                })
        });
    }

    pub(super) fn delete_tag(&mut self, tag: String, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let title = format!(
            "{} {tag}?",
            language::text(cx, "history.confirm.delete_tag_title_prefix")
        );
        let why = language::text(cx, "history.confirm.delete_tag_why");
        let ok = language::text(cx, "history.confirm.delete_tag_ok");
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, tag) = (this.clone(), tag.clone());
            alert
                .title(title.clone())
                .description(why.clone())
                .ok_text(ok.clone())
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let tag = tag.clone();
                    let _ = this.update(cx, |this, cx| {
                        let done = format!(
                            "{} {tag}",
                            language::text(cx, "history.op.deleted_tag_prefix")
                        );
                        this.run_op(
                            "history.op.deleting_tag",
                            done,
                            move |top| git::ops::delete_tag(top, &tag),
                            cx,
                        )
                    });
                    true
                })
        });
    }

    pub(super) fn push_tag(&mut self, tag: String, cx: &mut Context<Self>) {
        let Some(remote) = self.default_remote() else {
            let failed = language::text(cx, "history.op.no_remote");
            self.outcome = Some(Outcome::Failed(failed));
            cx.notify();
            return;
        };
        let done = format!(
            "{} {tag} {} {remote}",
            language::text(cx, "history.op.pushed_tag_prefix"),
            language::text(cx, "history.op.to_prefix")
        );
        self.run_op(
            "history.op.pushing_tag",
            done,
            move |top| git::ops::push_tag(top, &remote, &tag),
            cx,
        );
    }

    pub(super) fn lfs(&mut self, op: git::ops::Lfs, cx: &mut Context<Self>) {
        let remote = self.default_remote();
        let done = format!(
            "{} {}",
            language::text(cx, op.label_key()),
            language::text(cx, "history.op.lfs_done")
        );
        self.run_op(
            "history.op.lfs",
            done,
            move |top| git::ops::lfs(top, op, remote.as_deref()),
            cx,
        );
    }

    /// `origin` when there is one, else the first remote.
    pub(super) fn default_remote(&self) -> Option<String> {
        let remotes = &self.read()?.remotes;
        remotes
            .iter()
            .find(|r| *r == "origin")
            .or(remotes.first())
            .cloned()
    }

    pub(super) fn finish(&mut self, op: InProgress, abort: bool, cx: &mut Context<Self>) {
        if abort {
            let done = format!(
                "{} {}",
                language::text(cx, op.label_key()),
                language::text(cx, "history.op.aborted")
            );
            self.run_op(
                "history.op.aborting",
                done,
                move |top| git::ops::abort_in_progress(top, op),
                cx,
            );
        } else {
            let done = format!(
                "{} {}",
                language::text(cx, op.label_key()),
                language::text(cx, "history.op.finished")
            );
            self.run_op(
                "history.op.continuing",
                done,
                move |top| git::ops::continue_in_progress(top, op),
                cx,
            );
        }
    }

    pub(super) fn confirm_abort(
        &mut self,
        op: InProgress,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        let title = format!(
            "{} {}?",
            language::text(cx, "history.confirm.abort_title_prefix"),
            language::text(cx, op.label_key()).to_lowercase()
        );
        let why = language::text(cx, "history.confirm.abort_why");
        let ok = language::text(cx, "history.confirm.abort_ok");
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            alert
                .title(title.clone())
                .description(why.clone())
                .ok_text(ok.clone())
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.finish(op, true, cx));
                    true
                })
        });
    }

    pub(super) fn copy_hash(&self, hash: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(hash.to_string()));
    }

    /// The full message, read off the UI thread, then copied.
    pub(super) fn copy_message(&self, hash: String, cx: &mut Context<Self>) {
        let top = self.toplevel.clone();
        cx.spawn(async move |_, cx| {
            let message = cx
                .background_executor()
                .spawn(async move { git::ops::message(&top, &hash) })
                .await;
            if let Some(message) = message {
                cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(message)));
            }
        })
        .detach();
    }

    pub(super) fn explain(&self, short: &str, subject: &str, window: &mut Window, cx: &mut App) {
        window.dispatch_action(
            Box::new(AskAgent {
                cwd: self.toplevel.clone(),
                prompt: explain_prompt(short, subject),
            }),
            cx,
        );
    }

    pub(super) fn open_terminal(&self, window: &mut Window, cx: &mut App) {
        window.dispatch_action(
            Box::new(OpenTerminalAt {
                cwd: self.toplevel.clone(),
            }),
            cx,
        );
    }

    pub(super) fn open_file_diff(&self, path: String, window: &mut Window, cx: &mut App) {
        let Some(commit) = self.selected_commit() else {
            return;
        };
        window.dispatch_action(
            Box::new(OpenCommitDiff {
                root: self.toplevel.clone(),
                path: path.into(),
                commit: commit.hash.clone(),
                parent: commit.parents.first().cloned(),
            }),
            cx,
        );
    }

    // ── The inline prompt ───────────────────────────────────────────────────

    /// Ask for a name or a message under the toolbar; `initial` fills the
    /// first field.
    pub(super) fn ask(
        &mut self,
        ask: Ask,
        initial: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (first_hint, second_hint) = match &ask {
            Ask::Branch { .. } => ("history.prompt.branch_name", None),
            Ask::Tag { .. } => (
                "history.prompt.tag_name",
                Some("history.prompt.tag_message"),
            ),
            Ask::Stash => ("history.prompt.message", None),
            Ask::Remote => ("history.prompt.name", Some("history.prompt.url")),
            Ask::Reword => ("history.prompt.summary", None),
        };
        let first = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(language::text(cx, first_hint))
                .default_value(initial)
        });
        let second = second_hint.map(|hint| {
            cx.new(|cx| InputState::new(window, cx).placeholder(language::text(cx, hint)))
        });
        let mut subscriptions = Vec::new();
        for input in std::iter::once(&first).chain(second.as_ref()) {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.submit_prompt(window, cx);
                    }
                },
            ));
        }
        first.update(cx, |state, cx| state.focus(window, cx));
        self.prompt = Some(Prompt {
            ask,
            first,
            second,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    pub(super) fn cancel_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn submit_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.prompt.take() else {
            return;
        };
        let first = prompt.first.read(cx).value().to_string();
        let second = prompt
            .second
            .as_ref()
            .map(|s| s.read(cx).value().to_string())
            .unwrap_or_default();
        window.focus(&self.focus, cx);
        match prompt.ask {
            Ask::Branch { at, .. } => {
                let done = format!(
                    "{} {}",
                    language::text(cx, "history.op.created_switched_prefix"),
                    first.trim()
                );
                self.run_op(
                    "history.op.creating_branch",
                    done,
                    move |top| git::ops::create_branch(top, &first, &at, true),
                    cx,
                )
            }
            Ask::Tag { at, .. } => {
                let done = format!(
                    "{} {}",
                    language::text(cx, "history.op.created_tag_prefix"),
                    first.trim()
                );
                self.run_op(
                    "history.op.creating_tag",
                    done,
                    move |top| git::ops::create_tag(top, &first, &at, &second),
                    cx,
                )
            }
            Ask::Stash => {
                let done = language::text(cx, "history.op.stashed");
                self.run_op(
                    "history.op.stashing",
                    done,
                    move |top| git::stash_push(top, &first),
                    cx,
                )
            }
            Ask::Remote => {
                let done = format!(
                    "{} {}",
                    language::text(cx, "history.op.added_remote_prefix"),
                    first.trim()
                );
                self.run_op(
                    "history.op.adding_remote",
                    done,
                    move |top| git::ops::add_remote(top, &first, &second),
                    cx,
                )
            }
            Ask::Reword => {
                let done = language::text(cx, "history.op.message_saved");
                self.run_op(
                    "history.op.saving_message",
                    done,
                    move |top| {
                        let old = git::ops::message(top, "HEAD").unwrap_or_default();
                        git::ops::reword_head(top, &replace_subject(&old, &first))
                    },
                    cx,
                )
            }
        }
    }

    /// Reword HEAD's summary; its body stays as it is.
    pub(super) fn reword(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(subject) = self
            .commits
            .iter()
            .find(|c| c.head)
            .map(|c| c.subject.clone())
        else {
            return;
        };
        self.ask(Ask::Reword, subject, window, cx);
    }
}

fn short(hash: &str) -> &str {
    hash.get(..7).unwrap_or(hash)
}

#[cfg(test)]
mod tests {
    use super::{HistoryView, Outcome};
    use crate::shared::language;
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{AppContext as _, Entity, VisualTestContext, Window, WindowOptions};
    use std::cell::RefCell;
    use std::rc::Rc;

    fn windowed(
        cx: &mut gpui_kit::TestAppContext,
        build: impl FnOnce(&mut Window, &mut gpui_kit::Context<HistoryView>) -> HistoryView + 'static,
    ) -> (Entity<HistoryView>, VisualTestContext) {
        cx.update(gpui_kit::init);
        let built = Rc::new(RefCell::new(None));
        let slot = built.clone();
        let (handle, _) = cx
            .update(|cx| {
                gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
                    let view = cx.new(|cx| build(window, cx));
                    *slot.borrow_mut() = Some(view.clone());
                    view
                })
            })
            .unwrap();
        let view = built.borrow_mut().take().unwrap();
        let cx = VisualTestContext::from_window(handle, cx);
        cx.run_until_parked();
        (view, cx)
    }

    fn scratch(test: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gentle-history-confirm-{test}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn snapshot() -> crate::features::git::History {
        crate::features::git::History {
            commits: Vec::new(),
            total: 0,
            scope: crate::features::git::Scope::Head,
            current: Some("main".into()),
            branches: Default::default(),
            dirty: false,
            upstream: Some(("origin/main".into(), 1, 0)),
            remotes: vec!["origin".into()],
            in_progress: None,
            github: Some(("owner".into(), "repo".into())),
            pushed: true,
            head_subject: Some("Add pull requests".into()),
            base_branch: "main".into(),
        }
    }

    fn paint(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }

    /// Push and pull ask before running; Escape runs nothing and Enter
    /// actually invokes the git command (which fails in this empty folder).
    #[gpui::test]
    fn publishing_asks_first_and_only_runs_when_confirmed(cx: &mut gpui_kit::TestAppContext) {
        let root = scratch("publish");
        let root_for_view = root.clone();
        let (view, mut cx) = windowed(cx, move |window, cx| {
            HistoryView::new(root_for_view, window, cx)
        });
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.history = Some(Some(snapshot()));
                view.busy = None;
                view.outcome = None;
            });
        });

        // Push: cancel runs nothing.
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.confirm_push(window, cx));
            assert!(window.has_active_dialog(cx), "push asks first");
            assert!(view.read_with(cx, |view, _| view.busy.is_none()));
        });
        paint(&mut cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(!window.has_active_dialog(cx), "escape closes the dialog");
            view.update(cx, |view, _| {
                assert!(view.busy.is_none());
                assert!(view.outcome.is_none(), "cancel must run no git command");
            });
        });

        // Pull: cancel runs nothing either.
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.confirm_pull(window, cx));
            assert!(window.has_active_dialog(cx), "pull asks first");
            assert!(view.read_with(cx, |view, _| view.busy.is_none()));
        });
        paint(&mut cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(!window.has_active_dialog(cx));
            view.update(cx, |view, _| {
                assert!(view.busy.is_none());
                assert!(view.outcome.is_none(), "cancel must run no git command");
            });
        });

        // Push: Enter confirms and runs the command.
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.confirm_push(window, cx));
            assert!(window.has_active_dialog(cx));
        });
        paint(&mut cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                assert!(view.busy.is_none());
                assert!(
                    matches!(view.outcome, Some(Outcome::Failed(_))),
                    "confirming must run git"
                );
                view.outcome = None;
                // The reload after the push read the empty folder again.
                view.history = Some(Some(snapshot()));
            });
        });

        // Pull: Enter confirms and runs the command.
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.confirm_pull(window, cx));
            assert!(window.has_active_dialog(cx));
        });
        paint(&mut cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                assert!(view.busy.is_none());
                assert!(
                    matches!(view.outcome, Some(Outcome::Failed(_))),
                    "confirming must run git"
                );
            });
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Creating a pull request asks before running: without `gh` the footer
    /// carries the install hint, a branch not pushed yet offers the existing
    /// push confirmation, no GitHub remote says so, and cancelling the dialog
    /// runs nothing.
    #[gpui::test]
    fn creating_a_pull_request_asks_first_and_needs_gh(cx: &mut gpui_kit::TestAppContext) {
        let root = scratch("pull-request");
        let root_for_view = root.clone();
        let (view, mut cx) = windowed(cx, move |window, cx| {
            HistoryView::new(root_for_view, window, cx)
        });

        // No gh: a one-line notice with the install hint, no dialog.
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.history = Some(Some(snapshot()));
                view.gh = false;
                view.busy = None;
                view.outcome = None;
            });
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.create_pr(window, cx));
            assert!(!window.has_active_dialog(cx), "without gh no dialog opens");
        });
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let hint = language::text(cx, "git.pr.gh_missing");
                assert!(
                    matches!(&view.outcome, Some(Outcome::Failed(text)) if *text == hint),
                    "missing gh must say so"
                );
                assert!(
                    hint.contains("cli.github.com"),
                    "the notice carries the install hint: {hint}"
                );
                assert!(!hint.contains('\n'), "one line: {hint}");
                view.outcome = None;
                view.history = Some(Some(snapshot()));
                view.gh = true;
            });
        });

        // With gh, a GitHub remote and a pushed branch: the dialog asks first.
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.create_pr(window, cx));
            assert!(
                window.has_active_dialog(cx),
                "creating a pull request asks first"
            );
            assert!(view.read_with(cx, |view, _| view.busy.is_none()));
        });
        paint(&mut cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(!window.has_active_dialog(cx), "escape closes the dialog");
            view.update(cx, |view, _| {
                assert!(view.busy.is_none());
                assert!(view.outcome.is_none(), "cancel must run no gh command");
            });
        });

        // Not pushed yet: the existing confirmed push is offered instead.
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                let mut history = snapshot();
                history.pushed = false;
                history.upstream = None;
                view.history = Some(Some(history));
                view.gh = true;
                view.busy = None;
                view.outcome = None;
            });
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.create_pr(window, cx));
            assert!(
                window.has_active_dialog(cx),
                "an unpushed branch offers the push confirmation"
            );
            assert!(view.read_with(cx, |view, _| view.busy.is_none()));
        });
        paint(&mut cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(!window.has_active_dialog(cx));
            view.update(cx, |view, _| {
                assert!(view.busy.is_none());
                assert!(view.outcome.is_none(), "cancel must run no git command");
            });
        });

        // No GitHub remote: the footer says why instead of doing nothing.
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                let mut history = snapshot();
                history.github = None;
                view.history = Some(Some(history));
                view.gh = true;
                view.busy = None;
                view.outcome = None;
            });
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.create_pr(window, cx));
            assert!(!window.has_active_dialog(cx));
        });
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let expected = language::text(cx, "git.pr.error.no_remote");
                assert!(
                    matches!(&view.outcome, Some(Outcome::Failed(text)) if *text == expected),
                    "a missing GitHub remote must say so"
                );
            });
        });
        let _ = std::fs::remove_dir_all(&root);
    }
}
